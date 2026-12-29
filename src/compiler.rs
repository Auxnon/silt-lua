use std::{
    cmp::Ordering,
    collections::HashMap,
    fmt::{Display, Formatter},
    iter::Peekable,
    println, vec,
};

use colored::Colorize;
use gc_arena::{Gc, Mutation};

use crate::{
    lstr::{ConstIds, LuaStr},
    code::{ConstIndex, OpCode},
    error::{ErrorOut, ErrorTuple, SiltError, TokenCell, TokenTriple},
    function::FunctionObject,
    lexer::Lexer,
    token::{Operator, Token},
    value::Value,
};

// #[cfg(feature = "dev-out")]
// use colored::Colorize;
#[cfg(feature = "wasm")]
use serde::{Deserialize, Serialize};
#[cfg(feature = "wasm")]
use wasm_bindgen::prelude::*;

macro_rules! build_block_until_then_eat {
    ($self:ident, $mc:ident, $f:ident, $it:ident, $($rule:ident)|*) => {{
        while match $self.peek($it)? {
            $( Token::$rule)|* => {$self.eat($it); false}
            Token::EOF => {
                return Err($self.error_at(SiltError::UnterminatedBlock));
            }
            _ =>{declaration($self, $mc, $f, $it)?; true}
        } {
        }
    }};
}

macro_rules! build_block_until {
    ($self:ident, $mc:ident, $f:ident, $it:ident, $($rule:ident)|*) => {{
        while match $self.peek($it)? {
            $( Token::$rule)|* => false,
            Token::EOF => {
                return Err($self.error_at(SiltError::UnterminatedBlock));
            }
            _ =>{declaration($self, $mc, $f, $it)?; true}
        } {
        }
    }};
}

macro_rules! scope_and_block_until {
    ($self:ident, $mc:ident, $f:ident, $it:ident, $($rule:ident)|*) => {{
        begin_scope($self);
        build_block_until!($self, $mc, $f, $it, $($rule)|*);
        end_scope($self, $f, false);
    }};
}

// macro_rules! scope_and_block_until_then_eat {
//     ($self:ident,$e:ident,, $($rule:ident)|*) => {{
//         begin_scope($self);
//         build_block_until_then_eat!($self,$e:ident, $($rule)|*);
//         end_scope($self,false);
//     }};
// }

macro_rules! devnote {
    ($self:ident $it:ident $message:literal) => {
        #[cfg(feature = "dev-out")]
        println!(
            "=>{:?}\t\t//{:?}\t -> current: {}",
            $self.peek($it).unwrap_or(&Token::Nil).clone(),
            $self.get_current().unwrap_or(&Token::Nil),
            $message
        );
    };
}

macro_rules! devout {
        ($($arg:tt)*) => {
            #[cfg(feature = "dev-out")]
            println!($($arg)*);
        }
}

// macro_rules! op_assign {
//     ($self:ident, $ident:ident,$op:ident) => {{
//         let value = $self.expression();
//         let bin = Expression::Binary {
//             left: Box::new(Expression::Variable {
//                 $ident,
//                 location: $self.get_last_loc(),
//             }),
//             operator: Operator::$op,
//             right: Box::new(value),
//             location: $self.get_last_loc(),
//         };
//         Expression::Assign {
//             ident: $ident,
//             value: Box::new(bin),
//             location: $self.get_last_loc(),
//         }
//     }};
// }

/** error if missing, eat if present */
macro_rules! expect_token {
    ($self:ident $it:ident $token:ident) => {{
        if let Token::$token = $self.peek($it)? {
            $self.eat($it);
        } else {
            return Err($self.error_at(SiltError::ExpectedToken(Token::$token)));
        }
    };};
    ($self:ident, $it:ident, $token:ident, $custom_error:expr) => {{
        if let Token::$token = $self.peek($it)? {
            $self.eat($it);
        } else {
            return Err($custom_error);
        }
    };};
}

macro_rules! add {
    ($self:ident) => {{
        $self.increment_expression_count();
        #[cfg(feature = "dev-out")]
        println!("{} {}", "Add".on_cyan(), $self.get_expression_count());
    };};
}

// macro_rules! expect_token_exp {
//     ($self:ident $token:ident) => {{
//         if let Some(&Token::$token) = $self.peek() {
//             $self.eat();
//         } else {
//             $self.error(SiltError::ExpectedToken(Token::$token));
//             return Expression::InvalidExpression;
//         }
//     };};
// }

macro_rules! rule {
    ($prefix:expr, $infix:expr, $precedence:tt) => {{
        ParseRule {
            prefix: $prefix,
            infix: $infix,
            precedence: Precedence::$precedence,
        }
    }};
    () => {};
}

/** the higher the precedence, */
#[derive(PartialEq, PartialOrd)]
enum Precedence {
    None,
    Assignment, // =
    Or,         // or
    And,        // and
    Equality,   // == ~= !=
    Comparison, // < > <= >=
    BitOr,      // |
    BitXor,     // ~ (binary)
    BitAnd,     // &
    Shift,      // << >>
    Concat,     // ..
    Term,       // + -
    Factor,     // * / // %
    Unary,      // ~ - !
    Exponent,   // ^ (right-assoc, binds tighter than unary)
    Call,       // . ()
    Primary,
}
// precedence enum includes concat ..

type Ident = ConstIndex;

type Catch = Result<(), ErrorTuple>;

/// Toggles for silt's opt-in language extensions. A flag field only exists when
/// its backing cargo feature is compiled in — e.g. `bang_operator` is present
/// only under `feature = "bang"`, and every read of it is behind the same
/// `#[cfg]`. This keeps a disabled feature from leaving dead config surface.
#[derive(Clone, Copy, Debug)]
pub struct LanguageFlags {
    pub implicit_returns: bool,
    /// Arrow functions (`x -> …`). Present only with the `arrow` feature; an
    /// embedder may still toggle it off at runtime.
    #[cfg(feature = "arrow")]
    pub arrow_functions: bool,
    #[cfg(feature = "bang")]
    #[allow(dead_code)]
    pub bang_operator: bool,
    /// Luau-style compound assignment (`+= -= *= /= //= %= ^= ..=`). Present
    /// only with the `compound-assignment` feature; an embedder may still toggle
    /// it off at runtime.
    #[cfg(feature = "compound-assignment")]
    pub compound_assignment: bool,
}

impl Default for LanguageFlags {
    fn default() -> Self {
        Self {
            implicit_returns: false,
            #[cfg(feature = "arrow")]
            arrow_functions: true,
            #[cfg(feature = "bang")]
            bang_operator: false,
            #[cfg(feature = "compound-assignment")]
            compound_assignment: true,
        }
    }
}

impl Precedence {
    fn next(self) -> Self {
        match self {
            Precedence::None => Precedence::Assignment,
            Precedence::Assignment => Precedence::Or,
            Precedence::Or => Precedence::And,
            Precedence::And => Precedence::Equality,
            Precedence::Equality => Precedence::Comparison,
            Precedence::Comparison => Precedence::BitOr,
            Precedence::BitOr => Precedence::BitXor,
            Precedence::BitXor => Precedence::BitAnd,
            Precedence::BitAnd => Precedence::Shift,
            Precedence::Shift => Precedence::Concat,
            Precedence::Concat => Precedence::Term,
            Precedence::Term => Precedence::Factor,
            Precedence::Factor => Precedence::Unary,
            Precedence::Unary => Precedence::Exponent,
            Precedence::Exponent => Precedence::Call,
            Precedence::Call => Precedence::Primary,
            Precedence::Primary => Precedence::Primary, // TODO over?
        }
    }
}

impl Display for Precedence {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Precedence::None => write!(f, "None"),
            Precedence::Assignment => write!(f, "Assignment"),
            Precedence::Or => write!(f, "Or"),
            Precedence::And => write!(f, "And"),
            Precedence::Equality => write!(f, "Equality"),
            Precedence::Comparison => write!(f, "Comparison"),
            Precedence::BitOr => write!(f, "BitOr"),
            Precedence::BitXor => write!(f, "BitXor"),
            Precedence::BitAnd => write!(f, "BitAnd"),
            Precedence::Shift => write!(f, "Shift"),
            Precedence::Concat => write!(f, "Concat"),
            Precedence::Term => write!(f, "Term"),
            Precedence::Factor => write!(f, "Factor"),
            Precedence::Unary => write!(f, "Unary"),
            Precedence::Exponent => write!(f, "Exponent"),
            Precedence::Call => write!(f, "Call"),
            Precedence::Primary => write!(f, "Primary"),
        }
    }
}

struct ParseRule {
    prefix: for<'c> fn(
        &mut Compiler,
        mc: &Mutation<'c>,
        f: FnRef<'_, 'c>,
        it: &mut Peekable<Lexer>,
        can_assign: bool,
    ) -> Catch,
    infix: for<'c> fn(
        &mut Compiler,
        mc: &Mutation<'c>,
        f: FnRef<'_, 'c>,
        it: &mut Peekable<Lexer>,
        can_assign: bool,
    ) -> Catch,
    precedence: Precedence,
}

const WORD_MAP: [&str; 7] = [
    "keyword", "op", "number", "bool", "nil", "string", "comment",
];

// type LSPIndent =(usize, usize);
// todo!("make this work");
// todo!("add types feature");
// start, length, type
type LSPFormatMark = (usize, usize, u8);

#[cfg(feature = "wasm")]
#[derive(Serialize, Deserialize)]
pub struct LanguageServerOutput<'c> {
    #[serde(borrow)]
    legend: [&'c str; 7],
    map: Vec<LSPFormatMark>,
    indented: String, // indents: Vec<IndentMark>,
}
#[cfg(not(feature = "wasm"))]
pub struct LanguageServerOutput<'c> {
    legend: [&'c str; 7],
    map: Vec<LSPFormatMark>,
    indented: String, // indents: Vec<IndentMark>,
}

impl Display for LanguageServerOutput<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "legend [{}],\n map ", self.legend.join(","))?;
        for (s, l, t) in self.map.iter() {
            write!(f, "({} {} {}),", s, l, t)?;
        }
        writeln!(f, "{}", self.indented)
    }
}

/** stores a local identifier's name by boxed string, if none is provbided it serves as a placeholder for statements such as a loop, this way they cannot be resolved as variables */
struct Local {
    ident: Option<String>,
    /** scope depth, indepedent of functional depth */
    depth: usize,
    /** how many layers deep the local value is nested in a function, with 0 being global (should only happen once to reserve the root func on the stack) */
    functional_depth: usize,
    is_captured: bool,
    /// Static type (annotation, inference or narrowing). Compile-time only;
    /// read by the `typing` checker, `Any` otherwise.
    #[allow(dead_code)]
    ty: crate::types::Type,
}

/// Bookkeeping for one active loop so `break` can unwind cleanly.
struct LoopCtx {
    /// `local_count` captured before the loop pushed its control/body slots; a
    /// `break` pops `local_count - base_local_count` runtime values to undo them.
    base_local_count: usize,
    /// chunk indices of emitted `FORWARD(0)` break jumps, patched to the loop exit.
    break_jumps: Vec<usize>,
    /// `scope_depth` outside the body's scope: locals deeper than this belong to the
    /// current iteration, and a `continue` unwinds them.
    body_depth: usize,
    /// `FORWARD(0)` jumps of `continue`, patched to the end of the body (after its
    /// scope's pops, just before the loop's own step/rewind).
    continue_jumps: Vec<usize>,
    /// `repeat … until`: `continue` goes to the condition, which is compiled with the
    /// whole body's locals still on the stack.
    is_repeat: bool,
    /// For `repeat`: each continue's `(NILS(0) index, body locals live at that point)`;
    /// the NILS is patched to fill in the locals declared after it.
    repeat_continues: Vec<(usize, usize)>,
}

#[cfg(feature = "typing")]
mod typecheck;
mod destructure;

pub(crate) struct UpLocal {
    /** location on the overall stack */
    ident: u8,
    /** location on the immediately scoped stack, 1 if it's the first declared value in scope (after closure) */
    // scoped_ident: u8,
    neighboring: bool,
    universal_ident: u8,
    /// Static type of the captured local (compile-time only; read by the `typing` checker).
    #[allow(dead_code)]
    ty: crate::types::Type,
    /// The captured local's name (compile-time only; names it in snippet diagnostics).
    #[allow(dead_code)]
    name: String,
}

pub(crate) struct FunctionalState {
    pub up_values: Vec<UpLocal>,
    pub vararg: u8,
    /// we're making a function call or multi assignment and a vararg is at the end
    pub trailing_vararg: bool,
    /// Are we walking arguments for a function call or table build? Changes vararg stack behavior
    pub argument_mode: bool,
    /// tracks the number of values on the stack from comma-separated expressions
    pub expression_count: u8,
    /// hack to flip off a pop when an expression takes on statement properties, used only for := right now
    pub should_override_pop: bool,
    /// Declared return types (`function f(): T`), checked at each RETURN.
    #[cfg(feature = "typing")]
    pub ret_types: Option<Vec<crate::types::Type>>,
    /// Globals read or written in this body or any nested function (for the
    /// snippet verdict; merged into the parent when the body ends).
    #[cfg(feature = "typing")]
    pub referenced_globals: Vec<String>,
}
impl FunctionalState {
    pub fn new() -> Self {
        FunctionalState {
            up_values: vec![],
            vararg: 0,
            trailing_vararg: false,
            argument_mode: false,
            expression_count: 0,
            should_override_pop: false,
            #[cfg(feature = "typing")]
            ret_types: None,
            #[cfg(feature = "typing")]
            referenced_globals: vec![],
        }
    }
}

/// The enclosing statement's assignment bookkeeping, parked while a nested
/// function body compiles (see `Compiler::save_assignment_state`).
struct AssignmentState {
    var_stack: Vec<Option<(OpCode, OpCode)>>,
    var_set_stack: Vec<Option<(OpCode, OpCode)>>,
    expected_multi: u8,
    can_multivar_set: bool,
    /// the enclosing function's loops: `break`/`continue` never cross a function
    loops: Vec<LoopCtx>,
    #[cfg(feature = "typing")]
    type_stack: Vec<crate::types::Type>,
    #[cfg(feature = "typing")]
    type_starts: Vec<crate::error::TokenCell>,
}

type FnRef<'a, 'c> = &'a mut FunctionObject<'c>;
#[allow(dead_code)]
type OpOpCode = Option<OpCode>;

pub struct Compiler {
    // pub body: FunctionObject<'chnk>,
    pub current_index: usize,
    pub errors: Vec<ErrorTuple>,
    pub valid: bool,
    current: Result<Token, ErrorTuple>,
    current_location: TokenCell,
    /// Inclusive end of the current (last stored) token.
    current_end: TokenCell,
    /// Inclusive end of the last token consumed by any means (store, eat, pop).
    last_end: TokenCell,
    /// Start of each enclosing statement / expression being compiled. Emitted
    /// instructions span from the innermost one to `last_end`, so a runtime
    /// error can underline the whole expression that failed.
    span_starts: Vec<TokenCell>,
    scope_depth: usize,
    functional_depth: usize,
    // TODO we need a fail catch if we exceed a local variable amount of up values as well
    functional_states: Vec<FunctionalState>,
    /// hack
    /// tracks argument mode even if outside of functional scope (root level) this is a bit of a
    root_state: FunctionalState,
    local_offset: Vec<usize>,
    /** an offset tracker each time we descend into a new functional scope. For instance if we drop 1 level down from the root level that had 3 locals prior [A,B,C] then our stack looks like [root, A, B, C, fn] then we'll store 3 at this field's index 0 since the calling function is always at the bottom of the stack */
    local_functional_offset: Vec<usize>,
    locals: Vec<Local>,
    local_count: usize,
    /// This statement is a local declaration
    local_declare_mode: bool,
    /// The statement just compiled was an assignment or a `:=` declaration, which
    /// an implicit return must not return (see `expression_statement`).
    not_an_expression: bool,
    /// The next prefix parsed opens an expression statement (see `named_variable`).
    at_statement_start: bool,
    /// Code length just after the CONSTANT of a `.name` key, which a one-key
    /// read merges with (see `emit_chain_read`).
    dot_key_end: Option<usize>,
    /// Locals a `local` statement has reserved but not yet named (index into
    /// `locals`, name): a local is in scope only after its statement, so the
    /// right-hand side of `local x = x` still sees the outer `x`.
    pending_locals: Vec<(usize, String)>,
    /// The value just compiled is a parenthesized expression, which Lua cuts to
    /// one value: `(f())` and `(...)` never spread. Cleared by the next emit.
    grouped: bool,
    /// This statement is a `global` declaration (its names may take `: T` annotations)
    global_declare_mode: bool,
    labels: HashMap<String, usize>,
    /// Ids for string constants, kept across compiles so a REPL line's `f()`
    /// matches the `f` an earlier line defined.
    const_ids: ConstIds,
    // location: (usize, usize),
    // previous: TokenTuple,
    // pre_previous: TokenTuple,
    pending_gotos: Vec<(String, usize, TokenCell)>,
    /// Stack of enclosing loops (innermost last). Each entry records the
    /// `local_count` just before the loop pushed its control/body slots and the
    /// chunk indices of any `break` jumps awaiting a patch to the loop exit.
    loops: Vec<LoopCtx>,
    /// flag that a self calling method was used
    self_arg: bool,
    /** language flags for optional features */
    language_flags: LanguageFlags,
    /** tracks if the last statement was an expression for implicit returns */
    last_was_expression: bool,
    // return_count: u8,
    /// used for multi var assignment, start small, expand if really necessary
    var_stack: Vec<Option<(OpCode, OpCode)>>,
    /// men will do anything to not have to allocate a new vec
    var_set_stack: Vec<Option<(OpCode, OpCode)>>,
    expected_multi: u8,
    // TODO this is a decent stopgap to fix our multivar headaches BUT this will definitely break
    // in our implicit returns as they're treated as setters and wouldnt collapse expressions
    // correctly. If we walk our setters all the way to find an assignment (:=)
    /// can we gather multivars for setters? multivar return or gets must skip this
    can_multivar_set: bool,
    /// Source line of the most recently consumed `end` token (set by `block()`).
    /// Used by `build_function` to record the precise closing line of a function
    /// body for hotswap range detection.
    last_end_line: usize,
    /// Monotonic counter handing out a fresh source index to each top-level
    /// `compile()` call. Persists across compiles (the same `Compiler` is reused),
    /// so every distinct source the host feeds in gets a unique, stable index.
    source_counter: usize,
    /// The source index assigned to the compile currently in flight. Every
    /// `FunctionObject` produced in this pass (root and nested closures) is stamped
    /// with it, so a runtime error in any of them reports the right source.
    current_source_index: usize,
    /// The chunk name of the compile in flight, stamped like `current_source_index`.
    current_chunk_name: Option<std::rc::Rc<str>>,
    /// Static type checker state (see `compiler/typecheck.rs`).
    #[cfg(feature = "typing")]
    tc: typecheck::TypeCheck,
}

impl Compiler {
    /** Create a new compiler instance */
    pub fn new() -> Compiler {
        // assert!(p.len() == p.len());
        Self {
            // body: FunctionObject::new(None, true),
            current: Ok(Token::Nil),
            current_location: (0, 0),
            current_end: (0, 0),
            last_end: (0, 0),
            span_starts: vec![],
            current_index: 0,
            errors: vec![],
            valid: true,
            scope_depth: 0,
            functional_depth: 0,
            functional_states: vec![],
            root_state: FunctionalState::new(),
            locals: vec![Local {
                ident: None,
                depth: 0,
                functional_depth: 0,
                is_captured: false,
                ty: crate::types::Type::Any,
            }],
            local_functional_offset: vec![],
            local_offset: vec![],
            local_count: 1,
            local_declare_mode: false,
            not_an_expression: false,
            at_statement_start: false,
            dot_key_end: None,
            pending_locals: vec![],
            grouped: false,
            global_declare_mode: false,
            labels: HashMap::new(),
            const_ids: ConstIds::new(),
            pending_gotos: vec![],
            loops: vec![],
            // location: (0, 0),
            // previous: (Token::Nil, (0, 0)),
            // pre_previous: (Token::Nil, (0, 0)),
            self_arg: false,
            language_flags: LanguageFlags::default(),
            last_was_expression: false,
            var_stack: Vec::with_capacity(4),
            var_set_stack: Vec::with_capacity(4),
            expected_multi: 0,
            can_multivar_set: true,
            last_end_line: 0,
            source_counter: 0,
            current_source_index: crate::error::SOURCE_INDEX_UNKNOWN,
            current_chunk_name: None,
            #[cfg(feature = "typing")]
            tc: typecheck::TypeCheck::default(),
        }
    }

    /** Create a new compiler instance with language flags. `bang_operator` is
    ignored unless the `bang` feature is enabled (the field only exists then). */
    #[allow(unused_variables)]
    pub fn new_with_flags(
        implicit_returns: bool,
        arrow_functions: bool,
        bang_operator: bool,
    ) -> Compiler {
        let mut compiler = Self::new();
        compiler.language_flags = LanguageFlags {
            implicit_returns,
            #[cfg(feature = "arrow")]
            arrow_functions,
            #[cfg(feature = "bang")]
            bang_operator,
            ..LanguageFlags::default()
        };
        compiler
    }

    /** Syntax error with code at location */
    fn error_syntax(&mut self, code: SiltError, location: TokenCell) -> ErrorTuple {
        self.valid = false;
        ErrorTuple::new(code, location)
    }

    /**syntax error at current token location with provided code */
    fn error_at(&mut self, code: SiltError) -> ErrorTuple {
        let mut e = self.error_syntax(code, self.current_location);
        e.end = Some(self.current_end);
        e
    }

    /** Print all syntax errors */
    pub fn print_errors(&self) {
        for e in &self.errors {
            println!("!!{} at {}:{}", e.code, e.location.0, e.location.1);
        }
    }

    pub fn error_string(&self) -> String {
        let mut s = String::new();
        for e in &self.errors {
            s.push_str(&format!(
                "!!{} at {}:{}",
                e.code, e.location.0, e.location.1
            ));
        }
        s
    }

    /** Push error and location on to error stack */
    fn push_error(&mut self, code: ErrorTuple) {
        // An error reaching the compile loop means compilation failed; invalidate the
        // chunk. Most errors flow through `error_syntax` (which already clears `valid`),
        // but some are built as raw `ErrorTuple`s (e.g. `peek_triple`'s EOF branch) and
        // would otherwise leave `valid` true — the chunk then "succeeds" and runs garbage.
        self.valid = false;
        self.errors.push(code);
    }

    /** Return current array of errors */
    pub fn get_errors(&self) -> &Vec<ErrorTuple> {
        &self.errors
    }

    pub fn pop_errors(&mut self) -> Vec<ErrorTuple> {
        std::mem::replace(&mut self.errors, vec![])
    }

    fn set_can_multivar_set(&mut self, value: bool) {
        self.can_multivar_set = value;
        // println!("multi set to {}", value);
    }

    /// Take the in-flight assignment state (multi-var setter/getter stacks and
    /// their counters) so a nested function body starts clean; pair with
    /// `restore_assignment_state` once the body is compiled.
    fn save_assignment_state(&mut self) -> AssignmentState {
        AssignmentState {
            var_stack: std::mem::take(&mut self.var_stack),
            var_set_stack: std::mem::take(&mut self.var_set_stack),
            expected_multi: self.expected_multi,
            can_multivar_set: self.can_multivar_set,
            loops: std::mem::take(&mut self.loops),
            #[cfg(feature = "typing")]
            type_stack: std::mem::take(&mut self.tc.stack),
            #[cfg(feature = "typing")]
            type_starts: std::mem::take(&mut self.tc.starts),
        }
    }

    fn restore_assignment_state(&mut self, s: AssignmentState) {
        self.var_stack = s.var_stack;
        self.var_set_stack = s.var_set_stack;
        self.expected_multi = s.expected_multi;
        self.can_multivar_set = s.can_multivar_set;
        self.loops = s.loops;
        #[cfg(feature = "typing")]
        {
            self.tc.stack = s.type_stack;
            self.tc.starts = s.type_starts;
        }
    }

    // fn get_chunk(&self,e: &'a mut Emphereal) -> &'chnk Chunk {
    //     &e.body.chunk
    // }

    // fn get_chunk_mut(&mut self) -> &'chnk mut Chunk {
    //     &mut self.body.chunk
    // }

    fn get_chunk_size(&self, f: FnRef) -> usize {
        f.chunk.code.len()
    }

    fn write_code(&mut self, f: FnRef, byte: OpCode, location: TokenCell) -> usize {
        self.grouped = false;
        // set again by `single_table_index` right after its key's CONSTANT
        self.dot_key_end = None;
        #[cfg(feature = "typing")]
        self.tc_effect(f, &byte, location);
        let span = self.span_for(location);
        f.chunk.write_code_span(byte, location, span)
    }

    /// Span for an instruction emitted at `location`: from the start of the
    /// innermost statement/expression being compiled to the end of the last
    /// token consumed.
    fn span_for(&self, location: TokenCell) -> (TokenCell, TokenCell) {
        let start = match self.span_starts.last() {
            Some(&s) if location == (0, 0) || s < location => s,
            _ => location,
        };
        let end = if self.last_end > location { self.last_end } else { location };
        (start, end)
    }

    /// Note where a statement or expression begins; pair with `end_span(mark)`.
    fn begin_span(&mut self, start: TokenCell) -> usize {
        let mark = self.span_starts.len();
        self.span_starts.push(start);
        mark
    }

    fn end_span(&mut self, mark: usize) {
        self.span_starts.truncate(mark);
    }

    // fn read_last_code<'a, 'c: 'a>(&self, e: &mut Emphereal<'a,'c>) -> &'c OpCode {
    //     e.body.chunk.code.last().unwrap()
    //     // self.code.last().unwrap()
    // }

    fn write_identifier<'c>(&mut self, mc: &Mutation<'c>, f: FnRef<'_, 'c>, identifier: String) -> usize {
        let id = self.const_ids.id(&identifier);
        f.chunk.write_identifier(mc, identifier, id)
    }

    fn change_code(&mut self, f: FnRef, offset: usize, byte: OpCode) {
        f.chunk.code[offset] = byte;
    }
    fn get_code<'a, 'c: 'a>(&self, f: FnRef<'a, 'c>, offset: usize) -> &'a OpCode {
        &f.chunk.code[offset]
    }

    /** Tokens, not stack. Pop and return the token tuple, take care as this does not wipe the current token but does advance the iterator */
    /// Discard any pending `Comment` tokens from the parse stream. Comments are real
    /// lexer tokens (the LSP's separate lexer pass uses them for highlighting), but they
    /// are transparent to parsing — skipping them here makes every accessor comment-aware
    /// so a comment can appear anywhere (mid-expression, inside a table constructor, …),
    /// not just at a statement boundary.
    #[inline]
    fn skip_comments(iter: &mut Peekable<Lexer>) {
        while matches!(iter.peek(), Some(Ok((Token::Comment, _)))) {
            iter.next();
        }
    }

    fn pop(&mut self, iter: &mut Peekable<Lexer>) -> (Result<Token, ErrorTuple>, TokenCell) {
        Self::skip_comments(iter);
        self.current_index += 1;
        match iter.next() {
            Some(Ok(t)) => {
                // devout!("popped {}", t.0);
                self.last_end = t.1.end;
                (Ok(t.0), (t.1.line, t.1.col))
            }
            Some(Err(e)) => {
                let l = e.location;
                (Err(e), l)
            }
            None => (Ok(Token::EOF), (1, 0)),
        }
    }

    /** Force stack to pop N values without usual niceties, this both emits opcode and drops off the emulated stack locals */
    fn force_stack_pop(&mut self, f: FnRef, n: usize) {
        self.locals.truncate(self.locals.len() - n);
        // `break` and `repeat` pop by this count
        self.local_count -= n;
        if n == 0 {
            return; // nothing to pop; avoid emitting a no-op POPS(0)
        }
        // Peephole: when this scope/loop cleanup immediately follows another stack
        // pop (e.g. an assignment statement's discarded value, or a prior scope's
        // POPS), fold them into a single POPS instead of emitting POP;POPS — one
        // fewer instruction per loop iteration. Safe because the cleanup site is
        // never itself a jump target (jumps land at loop start or past the loop).
        let merged = match f.chunk.code.last() {
            Some(OpCode::POP) => Some(n as u8 + 1),
            Some(OpCode::POPS(m)) => Some(*m + n as u8),
            _ => None,
        };
        match merged {
            Some(total) => f.chunk.patch_last(OpCode::POPS(total)),
            None => self.emit_at(f, OpCode::POPS(n as u8)),
        }
    }

    /** Slightly faster pop that devourse the token or error, should follow a peek or risk skipping as possible error. Probably irrelevant otherwise. */
    fn eat(&mut self, iter: &mut Peekable<Lexer>) {
        Self::skip_comments(iter);
        self.current_index += 1;
        let _t = iter.next();
        if let Some(Ok((_, triple))) = &_t {
            self.last_end = triple.end;
        }
        #[cfg(feature = "dev-out")]
        {
            match _t {
                Some(Ok(t)) => println!("eat {}", t.0),
                Some(Err(e)) => println!("eat {}", e.code),
                None => println!("eat {:?}", Token::EOF),
            }
        }
    }

    /** pop and store on to self as current token tuple */
    fn store(&mut self, iter: &mut Peekable<Lexer>) {
        Self::skip_comments(iter);
        self.current_index += 1;
        (self.current, self.current_location) = match iter.next() {
            Some(Ok(t)) => {
                self.current_end = t.1.end;
                self.last_end = t.1.end;
                (Ok(t.0), (t.1.line, t.1.col))
            }
            Some(Err(er)) => {
                // self.error_syntax(e.code, e.location);
                let l = er.location;
                (Err(er), l)
            }
            None => (Ok(Token::EOF), (0, 0)),
        };
    }

    /** take by value and gain ownership of the currently stored token */
    fn copy_store(&mut self) -> Result<Token, ErrorTuple> {
        // std::mem::replace(&mut self.current, Ok(Token::Nil))
        self.current.clone()
    }

    /** take current, replace with next. a true pop*/
    #[allow(dead_code)]
    fn store_and_return(&mut self, iter: &mut Peekable<Lexer>) -> Result<Token, ErrorTuple> {
        self.current_index += 1;
        let (r, l) = match iter.next() {
            Some(Ok(t)) => {
                self.current_end = t.1.end;
                self.last_end = t.1.end;
                (Ok(t.0), (t.1.line, t.1.col))
            }
            Some(Err(e)) => {
                // self.error_syntax(e.code, e.location);
                let l = e.location;
                (Err(e), l)
            }
            None => (Ok(Token::EOF), (0, 0)),
        };

        self.current_location = l;
        std::mem::replace(&mut self.current, r)
    }

    /** return the current token result */
    fn get_current(&self) -> Result<&Token, ErrorTuple> {
        match &self.current {
            Ok(t) => {
                // devout!("get_current {}", t);
                Ok(t)
            }
            Err(e) => Err(e.clone()),
        }
    }

    fn drain_setters(&mut self, f: FnRef) {
        let vv: Vec<_> = self.var_set_stack.drain(..).rev().collect();
        for v in vv {
            if let Some(s) = v {
                // The setter opcode now consumes its value, so no trailing POP is
                // needed — multiple targets just pop successive values off the stack.
                self.write_code(f, s.0, self.current_location);
            }
        }
    }

    fn drain_getters(&mut self, f: FnRef) {
        devout!("{}", "drain getters".green());
        let vv: Vec<_> = self.var_stack.drain(..).collect();
        for v in vv {
            if let Some(s) = v {
                // println!("⭐⭐⭐DRAIN GETTERS {}",s.1);
                self.write_code(f, s.1, self.current_location);
            }
        }
    }

    /** only use after peek */
    // pub fn eat_out(&mut self) -> TokenResult {
    //     self.current_index += 1;
    //     self.iterator.next().unwrap()
    // }

    /** return the peeked token result */
    fn peek<'c>(&mut self, iter: &'c mut Peekable<Lexer>) -> Result<&'c Token, ErrorTuple> {
        Self::skip_comments(iter);
        match iter.peek() {
            Some(Ok(t)) => {
                // devout!("peek {}", t.0);
                Ok(&t.0)
            }
            Some(Err(e)) => {
                // self.error_syntax(e.code, e.location);
                devout!("!! peek err {}", e.code);
                let l = e.location;
                Err(ErrorTuple {
                    code: e.code.clone(),
                    location: l,
                    end: e.end,
                })
            }
            None => Ok(&Token::EOF),
        }
    }
    fn peek_triple<'c>(
        &mut self,
        iter: &'c mut Peekable<Lexer>,
    ) -> Result<&'c (Token, TokenTriple), ErrorTuple> {
        Self::skip_comments(iter);
        match iter.peek() {
            Some(Ok(t)) => {
                // devout!("peek {}", t.0);
                Ok(t)
            }
            Some(Err(e)) => {
                // self.error_syntax(e.code, e.location);
                devout!("!! peek err {}", e.code);
                let l = e.location;
                Err(ErrorTuple {
                    code: e.code.clone(),
                    location: l,
                    end: e.end,
                })
            }
            None => Err(ErrorTuple {
                code: SiltError::Unknown,
                location: (0, 0),
                end: None,
            }),
        }
    }

    /** return the peeked token tuple (token+location) result */
    fn peek_result<'c>(&mut self, iter: &'c mut Peekable<Lexer>) -> Result<&'c Token, ErrorTuple> {
        #[cfg(feature = "dev-out")]
        match iter.peek() {
            Some(r) => match r {
                Ok(t) => {
                    println!("peek_res {}", t.0);
                    Ok(&t.0)
                }
                Err(e) => {
                    println!("peek_res err {}", e.code);
                    Err(e.clone())
                }
            },
            None => Ok(&Token::EOF),
        }
        #[cfg(not(feature = "dev-out"))]
        {
            // let t = iter.peek();
            match iter.peek() {
                Some(r) => match r {
                    Ok(o) => Ok(&o.0),
                    Err(e) => Err(e.clone()),
                },
                None => Ok(&Token::EOF),
            }
        }
    }

    /** emit op code at token location */
    fn emit<'a, 'c: 'a>(&mut self, f: FnRef, op: OpCode, location: TokenCell) {
        #[cfg(feature = "dev-out")]
        {
            println!("emit ... {}", op);
            // self.chunk.print_chunk();
        }
        self.write_code(f, op, location);
    }

    /** emit op code at current token location */
    fn emit_at(&mut self, f: FnRef, op: OpCode) {
        #[cfg(feature = "dev-out")]
        {
            println!("emit_at ...{}", op);
            // self.chunk.print_chunk()
        }
        self.write_code(f, op, self.current_location);
    }

    /** emit op code at current token location */
    fn drop_last_if(&mut self, f: FnRef, op: &OpCode) {
        let _b = f.chunk.drop_last_if(op);
        #[cfg(feature = "dev-out")]
        {
            println!("{} drop_last_if {}? {}!", "DROP".on_red(), op, _b);
            // self.chunk.print_chunk()
        }
    }

    /** emit op code at current token location and return op index */
    fn emit_index(&mut self, f: FnRef, op: OpCode) -> usize {
        #[cfg(feature = "dev-out")]
        {
            println!("emit_index ... {}", op);
            // frame.chunk.print_chunk()
        }
        self.write_code(f, op, self.current_location)
    }

    /** patch the op code that specified index */
    fn patch(&mut self, f: FnRef, offset: usize) -> Catch {
        let jump = self.get_chunk_size(f) - offset - 1;
        if jump > u16::MAX as usize {
            return Err(self.error_at(SiltError::TooManyOperations));
        }
        // self.chunk.code[offset] = ((jump >> 8) & 0xff) as u8;
        // self.chunk.code[offset + 1] = (jump & 0xff) as u8;
        let c = self.get_code(f, offset);
        match c {
            OpCode::GOTO_IF_FALSE(_) => {
                self.change_code(f, offset, OpCode::GOTO_IF_FALSE(jump as u16));
            }
            OpCode::GOTO_IF_TRUE(_) => {
                self.change_code(f, offset, OpCode::GOTO_IF_TRUE(jump as u16));
            }
            OpCode::POP_AND_GOTO_IF_FALSE(_) => {
                self.change_code(f, offset, OpCode::POP_AND_GOTO_IF_FALSE(jump as u16));
            }
            OpCode::FORWARD(_) => self.change_code(f, offset, OpCode::FORWARD(jump as u16)),
            OpCode::REWIND(_) => self.change_code(f, offset, OpCode::REWIND(jump as u16)),
            OpCode::FOR_NUMERIC(_) => self.change_code(f, offset, OpCode::FOR_NUMERIC(jump as u16)),
            OpCode::FOR_GENERIC { count, exit: _ } => {
                let count = *count;
                self.change_code(f, offset, OpCode::FOR_GENERIC { count, exit: jump as u16 })
            }
            _ => {
                return Err(self.error_at(SiltError::ChunkCorrupt));
            }
        }
        Ok(())
    }

    fn emit_rewind(&mut self, f: FnRef, start: usize) {
        // we base the jump off of the index we'll be at one we've written the rewind op below
        let jump = (self.get_chunk_size(f) + 1) - start;
        if jump > u16::MAX as usize {
            self.error_at(SiltError::TooManyOperations);
        }
        self.write_code(f, OpCode::REWIND(jump as u16), self.current_location);
    }

    /// Emit the fused numeric-for tail. `start` is the body-top index it rewinds to
    /// when the loop continues (same backward-offset convention as `emit_rewind`);
    /// `pop` body locals are dropped first.
    fn emit_forloop(&mut self, f: FnRef, start: usize, pop: u8) {
        let jump = (self.get_chunk_size(f) + 1) - start;
        if jump > u16::MAX as usize {
            self.error_at(SiltError::TooManyOperations);
        }
        self.write_code(f, OpCode::FORLOOP(jump as u16, pop), self.current_location);
    }

    #[allow(dead_code)]
    fn set_label(&mut self, f: FnRef, label: String) {
        self.labels.insert(label, self.get_chunk_size(f));
    }

    /** Narrow a constant-table index to an operand. Past ConstIndex::MAX this is a
     * compile error rather than a silent wrap onto some other constant. */
    fn const_index(&mut self, index: usize) -> ConstIndex {
        match ConstIndex::try_from(index) {
            Ok(i) => i,
            Err(_) => {
                let e = self.error_at(SiltError::TooManyConstants);
                self.push_error(e);
                0
            }
        }
    }

    fn identifer_constant<'c>(&mut self, mc: &Mutation<'c>, f: FnRef<'_, 'c>, ident: String) -> ConstIndex {
        let i = self.write_identifier(mc, f, ident);
        self.const_index(i)
    }

    /** write to constant table  */
    fn write_constant<'a, 'c: 'a>(&mut self, f: FnRef<'a, 'c>, value: Value<'c>) -> ConstIndex {
        let i = f.chunk.write_constant(value);
        self.const_index(i)
    }

    /** write to constant table and emit the op code at location */
    fn constant<'a, 'c: 'a>(&mut self, f: FnRef<'_, 'c>, value: Value<'c>, location: TokenCell) {
        let constant = self.write_constant(f, value);
        self.emit(f, OpCode::CONSTANT { constant }, location);
    }

    /** write to constant table and emit the op code at the current location */
    fn constant_at<'a, 'c: 'a>(&mut self, f: FnRef<'_, 'c>, value: Value<'c>) {
        self.constant(f, value, self.current_location);
    }

    /** write identifier to constant table, remove duplicates, and emit code */
    fn emit_identifer_constant_at<'a, 'c: 'a>(&mut self, mc: &Mutation<'c>, f: FnRef<'_, 'c>, ident: String) {
        let constant = self.identifer_constant(mc, f, ident);
        self.emit(f, OpCode::CONSTANT { constant }, self.current_location);
    }

    #[allow(dead_code)]
    fn is_end(&mut self, iter: &mut Peekable<Lexer>) -> bool {
        match iter.peek() {
            None => true,
            _ => false,
        }
    }

    fn is_vararg_function(&self) -> bool {
        self.functional_depth > 0 && self.functional_states[self.functional_depth - 1].vararg > 0
    }

    fn is_arg_mode(&self) -> bool {
        if self.functional_depth > 0 {
            self.functional_states[self.functional_depth - 1].argument_mode
        } else {
            self.root_state.argument_mode
        }
    }
fn is_trailing_vararg(&self) -> bool {
        if self.functional_depth > 0 {
            self.functional_states[self.functional_depth - 1].trailing_vararg
        } else {
            self.root_state.trailing_vararg
        }
    }
fn set_trailing_vararg(&mut self,bool: bool){
        if self.functional_depth > 0 {
            self.functional_states[self.functional_depth - 1].trailing_vararg=bool;
        } else {
            self.root_state.trailing_vararg=bool;
        }
    }

    fn set_arg_mode(&mut self, bool: bool) {
        if self.functional_depth > 0 {
            self.functional_states[self.functional_depth - 1].argument_mode = bool;
        } else {
            self.root_state.argument_mode = bool;
        }
    }

    fn set_vararg(&mut self) {
        if self.functional_depth > 0 {
            // println!("{} {}", "Set local count".on_red(), self.local_count);
            self.functional_states[self.functional_depth - 1].vararg = (self.local_count) as u8;
        }
    }
    fn get_vararg(&self) -> u8 {
        if self.functional_depth > 0 {
            return self.functional_states[self.functional_depth - 1].vararg;
        }
        0
    }

    fn set_expression_count(&mut self, val: u8) {
        if self.functional_depth > 0 {
            self.functional_states[self.functional_depth - 1].expression_count = val;
        } else {
            self.root_state.expression_count = val;
        }
    }

    fn get_expression_count(&self) -> u8 {
        if self.functional_depth > 0 {
            self.functional_states[self.functional_depth - 1].expression_count
        } else {
            self.root_state.expression_count
        }
    }

    fn increment_expression_count(&mut self) {
        if self.functional_depth > 0 {
            self.functional_states[self.functional_depth - 1].expression_count += 1;
        } else {
            self.root_state.expression_count += 1;
        }
    }

    fn flip_override_pop(&mut self) -> bool {
        let reff = if self.functional_depth > 0 {
            &mut self.functional_states[self.functional_depth - 1].should_override_pop
        } else {
            &mut self.root_state.should_override_pop
        };
        let res = *reff;
        (*reff) = false;
        res
    }

    fn override_pop(&mut self) {
        if self.functional_depth > 0 {
            self.functional_states[self.functional_depth - 1].should_override_pop = true;
        } else {
            self.root_state.should_override_pop = true;
        }
    }

    /** replaces the conents of func with the compilers body */
    // fn swap_function(&mut self, func: &mut FunctionObject<'chnk>) {
    //     swap(&mut self.body, func);
    // }

    fn get_rule(token: &Token) -> ParseRule {
        // ParseRule {
        //     prefix: Some(|self| self.grouping()),
        //     infix: None,
        //     precedence: Precedence::None,
        // },
        // let func: dyn FnMut(&mut Compiler<'_>) = &Self::grouping;
        // store reference of callable function within self
        // let func: &fn(&'a mut Compiler<'_>) = &Self::grouping as &fn(&'a mut Compiler<'_>);
        // let func: fn(&mut Compiler) = unary;

        match token {
            Token::OpenParen => rule!(grouping, call, Call),
            Token::OpenBrace => rule!(tabulate, void, None),
            Token::Assign => rule!(void, void, None),
            // method call on a non-identifier receiver, e.g. `("hi"):upper()`.
            // Identifier/table receivers are consumed earlier in named_variable.
            Token::Colon => rule!(void, method_infix, Call),
            Token::Op(op) => match op {
                Operator::Sub => rule!(unary, binary, Term),
                Operator::Add => rule!(void, binary, Term),
                Operator::Multiply => rule!(void, binary, Factor),
                Operator::Divide => rule!(void, binary, Factor),
                Operator::Modulus => rule!(void, binary, Factor),
                Operator::FloorDivide => rule!(void, binary, Factor),
                // `^` is right-associative and binds tighter than unary, so it
                // uses a dedicated infix and the Exponent precedence level.
                Operator::Exponent => rule!(void, exponent, Exponent),
                Operator::Not => rule!(unary, void, None),
                Operator::NotEqual => rule!(void, binary, Equality),
                Operator::Equal => rule!(void, binary, Equality),
                Operator::Less => rule!(void, binary, Comparison),
                Operator::LessEqual => rule!(void, binary, Comparison),
                Operator::Greater => rule!(void, binary, Comparison),
                Operator::GreaterEqual => rule!(void, binary, Comparison),
                Operator::Concat => rule!(void, concat, Concat),
                Operator::And => rule!(void, and, And),
                Operator::Or => rule!(void, or, Or),
                Operator::BitOr => rule!(void, binary, BitOr),
                // `~` is unary bitwise-not (prefix) and binary xor (infix)
                Operator::Tilde => rule!(unary, binary, BitXor),
                Operator::BitAnd => rule!(void, binary, BitAnd),
                Operator::ShiftLeft => rule!(void, binary, Shift),
                Operator::ShiftRight => rule!(void, binary, Shift),
                Operator::Length => rule!(unary, void, None),
                _ => rule!(void, void, None),
            },
            Token::Identifier(_) => rule!(variable, void, None),
            Token::Function => rule!(function_expression, void, None),
            Token::VarArg => rule!(vararg_variable, void, None),
            // Postfix field/index access on any expression (grouped, call result, …).
            // Bare variables are still handled eagerly by `named_variable`.
            Token::Dot => rule!(void, dot_infix, Call),
            Token::OpenBracket => rule!(void, index_infix, Call),
            Token::Integer(_) => rule!(integer, void, None),
            Token::Number(_) => rule!(number, void, None),
            Token::StringLiteral(_) => rule!(string, void, None),
            Token::Nil => rule!(literal, void, None),
            Token::True => rule!(literal, void, None),
            Token::False => rule!(literal, void, None),
            // Token::Bang => rule!(unary, void, None),
            _ => rule!(void, void, None),
        }
    }

    fn compile<'c>(
        &mut self,
        mc: &Mutation<'c>,
        name: Option<&str>,
        source: &str,
    ) -> FunctionObject<'c> {
        #[cfg(feature = "dev-out")]
        {
            let lexer = Lexer::new(source);
            lexer.for_each(|r| match r {
                Ok(t) => {
                    println!("token {}", t.0);
                }
                Err(e) => println!("err {}", e),
            });
        }
        // A Compiler is reused across many `run`s by hosts. Everything except the
        // language flags and the source counter is per-compile state (locals,
        // scope/functional depth, var stacks, labels, loops, `valid`…); carrying it
        // over made the second chunk's locals address the first chunk's slots.
        let flags = self.language_flags;
        let source_counter = self.source_counter;
        // Host type declarations describe the embedding, not a chunk: keep them.
        #[cfg(feature = "typing")]
        let declared = std::mem::take(&mut self.tc.declared);
        *self = Compiler::new();
        self.language_flags = flags;
        self.source_counter = source_counter;
        #[cfg(feature = "typing")]
        {
            self.tc.declared = declared;
        }

        // Hand this compile a fresh source index and record it as the "current"
        // one so every nested FunctionObject::new below stamps the same value.
        let source_index = self.source_counter;
        self.source_counter += 1;
        self.current_source_index = source_index;
        self.current_chunk_name = name.map(std::rc::Rc::from);
        #[cfg(feature = "typing")]
        self.tc_prescan(source);

        let lexer = Lexer::new(source);
        let mut body = FunctionObject::new(to_op_string(name), true);
        body.source_index = source_index;
        body.chunk_name = self.current_chunk_name.clone();
        let mut iter = lexer.peekable();

        while iter.peek().is_some() {
            match declaration(self, mc, &mut body, &mut iter) {
                Ok(()) => {}
                Err(e) => {
                    self.push_error(e);
                    self.synchronize(&mut iter);
                }
            }
        }

        // Handle implicit returns for multiple expressions
        if self.language_flags.implicit_returns && self.last_was_expression {
            // If we have multiple expressions, keep them all on the stack
            // Otherwise, drop the last POP to keep the single expression
            if self.get_expression_count() <= 1 {
                self.drop_last_if(&mut body, &OpCode::POP);
            }
        } else if self.last_was_expression {
            // a script ending in a bare call yields that call's result
            self.drop_last_if(&mut body, &OpCode::POP);
        } else {
            // anything else yields nil. The last POP is not ours to drop: after
            // `if … else f() end` it is inside the else branch, and dropping it
            // left the jump past the end of the code
            self.emit(&mut body, OpCode::NIL, (0, 0));
        }
        // self.expression_count we should convert to tuple right? piping to CLI ???
        #[cfg(feature = "typing")]
        {
            self.tc.implicit_return = true;
        }
        self.emit(&mut body, OpCode::RETURN(0), (0, 0));
        #[cfg(feature = "typing")]
        {
            self.tc.implicit_return = false;
        }
        if !self.valid {
            body.chunk.invalidate();
        }
        body
    }

    pub fn try_compile<'c>(
        &mut self,
        mc: &Mutation<'c>,
        name: Option<&str>,
        source: &str,
    ) -> Result<FunctionObject<'c>, ErrorOut> {
        let obj = self.compile(mc, name, source);
        if obj.chunk.is_valid() {
            Ok(obj)
        } else {
            Err(ErrorOut {
                errors: self.pop_errors(),
                source: to_op_string(name),
                // `compile()` just assigned this to the failed source.
                source_index: self.current_source_index,
            })
        }
    }

    pub fn lsp(&mut self, source: &str, format: bool) -> LanguageServerOutput<'_> {
        let mut map = Vec::new();
        let mut indented = String::new();
        let mut indent_level = 0;
        let mut at_line_start = true;
        let mut last_pos = 0;
        let mut offset: isize = 0;

        let lexer = Lexer::new(source);
        let mut iter = lexer.peekable();

        while let Some(token_result) = iter.next() {
            match token_result {
                Ok((
                    token,
                    TokenTriple {
                        line: _,
                        col: _,
                        index,
                        length,
                        ..
                    },
                )) => {
                    let start = index;
                    // Add any whitespace/newlines between tokens to maintain formatting
                    if start > last_pos && format {
                        let between = &source[last_pos..start];
                        // indented.push_str(between);

                        devout!(">>{}<<", between);
                        // Track if we're at the start of a new line
                        if between.contains('\n') {
                            let squash: String = between
                                .chars()
                                .filter(|c| !c.is_whitespace() || *c == '\n')
                                .collect();
                            offset -= (between.len() as isize) - squash.len() as isize;
                            indented.push_str(&squash);
                            at_line_start = true;
                        } else {
                            indented.push_str(between);
                        }
                    }

                    // Add indentation at the start of new lines
                    if format && at_line_start && !matches!(token, Token::EOF) {
                        // Adjust indent level based on token
                        match &token {
                            Token::End | Token::Else | Token::ElseIf => {
                                if indent_level > 0 {
                                    indent_level -= 1;
                                }
                            }
                            _ => {}
                        }

                        for _ in 0..indent_level {
                            indented.push('\t');
                        }
                        at_line_start = false;
                    }

                    let token_type = match &token {
                        // Keywords (type 1)
                        Token::Local
                        | Token::Global
                        | Token::Function
                        | Token::If
                        | Token::Then
                        | Token::Else
                        | Token::ElseIf
                        | Token::End
                        | Token::While
                        | Token::Do
                        | Token::For
                        | Token::Return
                        | Token::Print
                        | Token::Goto => 1,

                        // Ops (type 2)
                        Token::Op(_) | Token::Assign => 2,

                        // Values (type 3) - numbers
                        Token::Integer(_) | Token::Number(_) => 3,

                        // Values (type 4) - bool
                        Token::True | Token::False => 4,

                        // Values (type 5) - nil
                        Token::Nil => 5,

                        // Strings (type 6)
                        Token::StringLiteral(_) => 6,
                        // Comment (type 7)
                        Token::Comment => 7,

                        // Everything else that's not a comment
                        _ => 0,
                    };

                    // Only add non-whitespace tokens to the map
                    if !matches!(token, Token::EOF) {
                        // println!("start len {} {}", start, length);
                        let token_str = &source[start..start + length];
                        devout!("~{}~", token_str);
                        if !token_str.trim().is_empty() {
                            let i: usize = if offset < 0 {
                                start.checked_sub(offset.wrapping_abs() as usize)
                            } else {
                                start.checked_add(offset as usize)
                            }
                            .unwrap_or(0);
                            map.push((i, length, token_type));
                            if format {
                                indented.push_str(token_str);
                            }
                        }
                    }

                    if format {
                        // Adjust indent level for tokens that increase nesting
                        match &token {
                            Token::Then | Token::Do | Token::Function => {
                                indent_level += 1;
                            }
                            _ => {}
                        }
                    }

                    last_pos = start + length;
                }
                Err(_) => {
                    // Skip error tokens but continue processing
                    continue;
                }
            }
        }

        if format {
            // Add any remaining content after the last token
            if last_pos < source.len() {
                indented.push_str(&source[last_pos..]);
            }
        } else {
            indented = source.to_owned();
        }

        LanguageServerOutput {
            legend: WORD_MAP,
            map,
            indented,
        }
    }

    #[cfg(feature = "wasm")]
    pub fn lsp_wasm(&mut self, source: &str, format: bool) -> String {
        let output = self.lsp(source, format);
        serde_json::to_string(&output).unwrap_or_else(|_| "{}".to_string())
    }
}

#[cfg(feature = "wasm")]
#[wasm_bindgen]
pub fn lsp(source: &str, format: bool) -> String {
    let mut compiler = Compiler::new();
    let output = compiler.lsp(source, format);
    serde_json::to_string(&output).unwrap_or_else(|_| "{}".to_string())
}

impl Compiler {
    /// Error recovery. CRITICAL: this must always consume at least one token.
    /// `compile()` loops `while iter.peek().is_some()`, so if a failed
    /// `declaration` left the offending token in place (e.g. an unlexable char
    /// that surfaces as a peek `Err`), the loop would re-parse it forever and
    /// hang. After guaranteeing progress we skip ahead to a likely statement
    /// boundary so a single bad token doesn't cascade into a flood of errors.
    fn synchronize(&mut self, iter: &mut Peekable<Lexer>) {
        self.eat(iter);
        loop {
            let at_boundary = match iter.peek() {
                None => true,
                Some(Ok(tt)) => matches!(
                    &tt.0,
                    Token::Local
                        | Token::Global
                        | Token::Function
                        | Token::If
                        | Token::While
                        | Token::For
                        | Token::Return
                        | Token::Do
                        | Token::End
                        | Token::Print
                        | Token::Goto
                        | Token::ColonColon
                        | Token::SemiColon
                ),
                // a run of unlexable characters: keep eating so we don't spin
                Some(Err(_)) => false,
            };
            if at_boundary {
                break;
            }
            self.eat(iter);
        }
    }

    fn parse_precedence<'c>(
        &mut self,
        mc: &Mutation<'c>,
        f: FnRef<'_, 'c>,
        it: &mut Peekable<Lexer>,
        precedence: Precedence,
        skip_step: bool,
    ) -> Catch {
        if !skip_step {
            self.store(it);
        }
        let mark = self.begin_span(self.current_location);
        let r = self.parse_precedence_inner(mc, f, it, precedence);
        self.end_span(mark);
        r
    }

    fn parse_precedence_inner<'c>(
        &mut self,
        mc: &Mutation<'c>,
        f: FnRef<'_, 'c>,
        it: &mut Peekable<Lexer>,
        precedence: Precedence,
    ) -> Catch {
        // self.store(); // MARK with store first it works for normal statements, but it breaks for incomplete expressions that are meant to pop off
        // Basically the integer we just saw is dropped off when we reach here because of store
        let t = self.get_current()?;

        devout!("check rule for token {}", t);
        let rule = Self::get_rule(t);
        // #[cfg(feature = "dev-out")]
        devout!(
            "target precedence:  {}, current precedence: {}",
            precedence,
            rule.precedence,
        );
        // A token whose prefix rule is `void` cannot begin an expression: a stray
        // closing `)`/`}`/`]`, a leading binary operator, a `,`, etc. The single-pass
        // parser used to silently no-op on these (dropping the token), so malformed
        // input like `local x = )` compiled clean. Report it instead so the CLI and
        // LSP surface a real diagnostic (PLAN §1.0 leniency).
        let void_prefix: for<'v> fn(
            &mut Compiler,
            &Mutation<'v>,
            FnRef<'_, 'v>,
            &mut Peekable<Lexer>,
            bool,
        ) -> Catch = void;
        if rule.prefix as usize == void_prefix as usize {
            let tok = t.clone();
            return Err(self.error_at(SiltError::InvalidTokenPlacement(tok)));
        }
        let can_assign = precedence <= Precedence::Assignment;
        // only the variable that opens a statement may be declared with `:=`
        let is_ident = matches!(t, Token::Identifier(_));
        let at_start = std::mem::take(&mut self.at_statement_start);
        self.at_statement_start = at_start && is_ident;
        (rule.prefix)(self, mc, f, it, can_assign)?;

        self.infix_loop(mc, f, it, precedence)?;

        // TODO test this with `local b="b" sprint b`
        if can_assign
            && if let Token::Assign = self.peek(it)? {
                true
            } else {
                false
            }
        {
            let res = self.peek(it)?.clone();
            return Err(self.error_at(SiltError::InvalidAssignment(res)));
        }

        // if skip_step {
        //     self.store();
        // }
        Ok(())
    }

    /// Run the Pratt infix loop given a value already produced on the stack:
    /// consume and emit each infix operator whose precedence is >= `precedence`.
    /// Shared by `parse_precedence` and by callers that have emitted a value
    /// directly (e.g. recovering a grouped method call) and need to continue.
    fn infix_loop<'c>(
        &mut self,
        mc: &Mutation<'c>,
        f: FnRef<'_, 'c>,
        it: &mut Peekable<Lexer>,
        precedence: Precedence,
    ) -> Catch {
        loop {
            let c = self.peek_result(it);
            let rule = match c {
                Ok(&Token::EOF) => break,
                Ok(t) => Self::get_rule(t),
                Err(e) => return Err(e.clone()),
            };
            if precedence > rule.precedence {
                break;
            }
            // `[a, b] = t` on the next line is a new statement, not an index
            if destructure::bracket_pattern_ahead(self, it) {
                break;
            }
            self.store(it);
            (rule.infix)(self, mc, f, it, false)?;
        }
        Ok(())
    }
}

fn declaration<'a, 'c: 'a>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'a, 'c>,
    it: &mut Peekable<Lexer>,
) -> Catch {
    devout!("----------------------------");
    devnote!(this it "declaration");
    let t = this.peek(it)?;
    if t == &Token::Comment {
        this.eat(it);
        return Ok(());
    }

    // Reset expression tracking for each declaration
    this.last_was_expression = false;
    #[cfg(feature = "typing")]
    this.tc_reset_statement();

    let start = match this.peek_triple(it) {
        Ok(t) => (t.1.line, t.1.col),
        Err(_) => this.current_location,
    };
    let mark = this.begin_span(start);
    let r = declaration_inner(this, mc, f, it);
    this.end_span(mark);
    r
}

fn declaration_inner<'a, 'c: 'a>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'a, 'c>,
    it: &mut Peekable<Lexer>,
) -> Catch {
    let brace_pattern =
        matches!(this.peek(it)?, Token::OpenBrace) && destructure::brace_starts_pattern(it);
    let t = this.peek(it)?;
    match t {
        // `--!strict` (and other `--!` flags): a directive, not a statement.
        Token::Flag(flag) => {
            #[cfg(feature = "typing")]
            if matches!(flag, crate::token::Flag::Strict) {
                this.tc.strict = true;
            }
            #[cfg(not(feature = "typing"))]
            let _ = flag;
            this.eat(it);
        }
        Token::Local => declaration_keyword(this, mc, f, it, true, false)?,
        Token::Global => declaration_keyword(this, mc, f, it, false, false)?,
        Token::Function => {
            this.eat(it);
            define_function(this, mc, f, it, false, None)?;
        }
        // `[a, b] = t` / `{x, y} := v`: a pattern opens the statement
        Token::OpenBracket => destructure::pattern_statement(this, mc, f, it)?,
        Token::OpenBrace if brace_pattern => {
            destructure::pattern_statement(this, mc, f, it)?
        }
        _ => statement(this, mc, f, it)?,
    }
    Ok(())
}

fn declaration_keyword<'a, 'c: 'a>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'a, 'c>,
    it: &mut Peekable<Lexer>,
    local: bool,
    already_function: bool,
) -> Catch {
    devnote!(this it "declaration_keyword");
    this.local_declare_mode = local;
    this.eat(it);
    // let (res, location) = this.pop(it);
    let (r, l) = this.peek_triple(it)?;
    let location = l.clone();
    let res = r.clone();
    match res {
        Token::Identifier(ident) => {
            pre_statement(this);
            if this.scope_depth > 0 && local {
                //local
                //TODO should we warn? redefine_behavior(this,ident)?

                // add_local(this, it, ident)?;
                this.override_pop();
                // this.eat(it);
                let mark = this.pending_locals.len();
                let r = typing(this, mc, f, it, None);
                name_pending_locals(this, mark);
                r?;
            } else {
                this.global_declare_mode = !local;
                let ident = this.identifer_constant(mc, f, ident.to_string());
                let mark = this.pending_locals.len();
                let r = typing(
                    this,
                    mc,
                    f,
                    it,
                    Some((ident, (location.line, location.col))),
                );
                name_pending_locals(this, mark);
                r?;
                this.global_declare_mode = false;
                // typing(this, f, it, Some((ident, (location.line,location.col))))?;
            }
            // the initializer went through expression_statement, but a declaration
            // is not an expression: a function ending in `local x = 1` returns nil
            this.last_was_expression = false;
        }
        // `local {x, y} = v` / `local [a, b] = t`
        Token::OpenBrace | Token::OpenBracket if local => {
            destructure::local_pattern(this, mc, f, it)?;
            this.last_was_expression = false;
        }
        Token::Function => {
            if !already_function {
                this.eat(it);
                define_function(this, mc, f, it, local, None)?;
            } else {
                return Err(this.error_at(SiltError::ExpectedLocalIdentifier));
                // Statement::InvalidStatement
            }
        }
        // `local`/`global` followed by anything that is not an identifier or
        // `function` (e.g. `local = 5`, `local 5`, `local`+EOF) is malformed. This
        // used to `todo!()` — a panic that would take down the LSP server — so report
        // it as a real error pointing at the offending token (PLAN §1.0 leniency).
        _ => return Err(this.error_syntax(SiltError::ExpectedLocalIdentifier, (location.line, location.col))),
    }
    Ok(())
}

#[allow(dead_code)]
fn declaration_scope<'a, 'c: 'a>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    ident: String,
    local: bool,
    location: TokenCell,
) -> Catch {
    if this.scope_depth > 0 && local {
        //local
        //TODO should we warn? redefine_behavior(this,ident)?
        add_local(this, ident)?;
        typing(this, mc, f, it, None)?;
    } else {
        let ident = this.identifer_constant(mc, f, ident);
        typing(this, mc, f, it, Some((ident, location)))?;
    }
    Ok(())
}

// TODO Warning?
// fn redefine_behavior(this: &mut Compiler, ident: Box<String>) -> Catch {
//     // TODO depth !=-1 ?
//     for l in this.locals.iter().rev() {
//         if l.depth != -1 && l.depth < this.scope_depth {
//             return Ok(());
//         } else {
//             if l.ident == ident {
//                 return Err(this.error_at(SiltError::AlreadyDefined(ident)));
//             }
//         }
//     }
//     Ok(())
// }

/// Reserve the slot for a name a `local` statement declares, without bringing
/// the name into scope yet (see `pending_locals`). The setter/getter pair is
/// unused for a declaration (its value lands in the slot), so it is a dummy.
fn declare_pending_local(this: &mut Compiler, ident: String) -> Result<(OpCode, OpCode), ErrorTuple> {
    add_local_placeholder(this)?;
    this.pending_locals.push((this.locals.len() - 1, ident));
    Ok((OpCode::NIL, OpCode::NIL))
}

/// Bring the names reserved since `mark` into scope: their statement is done.
fn name_pending_locals(this: &mut Compiler, mark: usize) {
    for (i, name) in this.pending_locals.drain(mark..) {
        if let Some(local) = this.locals.get_mut(i) {
            local.ident = Some(name);
        }
    }
}

/** Store location as a local to resolve getters with, the index pointing to the stack */
fn add_local(
    this: &mut Compiler,
    ident: String,
) -> Result<u8, ErrorTuple> {
    _add_local(this,  Some(ident))
}

/** Store location on the stack with a placeholder that cannot be resolved as a variable, only reserves for operations */
fn add_local_placeholder(this: &mut Compiler) -> Result<u8, ErrorTuple> {
    _add_local(this, None)
}

fn _add_local(
    this: &mut Compiler,
    ident: Option<String>,
) -> Result<u8, ErrorTuple> {
    // devnote!(this _it "add_local");
    // let offset = if this.functional_depth > 0 {
    //     this.local_functional_offset[this.functional_depth - 1]
    // } else {
    //     0
    // };


    let i = this.local_count; //- offset;
    if i == 255 {
        return Err(this.error_at(SiltError::TooManyLocals));
    }
    this.locals.push(Local {
        ident,
        depth: this.scope_depth,
        functional_depth: this.functional_depth,
        is_captured: false,
        ty: crate::types::Type::Any,
    });
    this.local_count += 1;
    // let offset = if this.functional_depth > 0 {
    //     this.local_functional_offset[this.functional_depth - 1]
    // } else {
    //     0
    // };
    Ok(i as u8)
}

// /** Remove a single reserved local */
// fn pop_local(this: &mut Compiler) {
//     devnote!(this "pop_local");
//     this.local_count -= 1;
//     this.locals.pop();
// }

fn resolve_local(
    this: &mut Compiler,
    _it: &mut Peekable<Lexer>,
    ident: &String,
) -> Option<(u8, bool)> {
    // println!("❓resolve_local {}", ident);
    devnote!(this _it "resolve_local");
    devout!("{} {}::{}","resolve stack".on_magenta(),ident,this.locals.iter().map(|l|l.ident.clone().unwrap_or("~".to_string())).collect::<Vec<String>>().join(","));
    for (i, l) in this.locals.iter_mut().enumerate().rev() {
        // println!(
        //     " ⭐ test {} ({}) against {}",
        //     l.ident.clone().unwrap_or("_".to_string()),
        //     i,
        //     ident
        // );
        if let Some(local_ident) = &l.ident {
            if local_ident == ident {
                #[cfg(feature = "dev-out")]
                println!("matched local {}->{} at {}", ident, local_ident, i);
                let ident_byte = i as u8;

                // first establish we're accessing a value by a closure, it exists outside this function
                let is_upvalue = l.functional_depth < this.functional_depth;
                return if is_upvalue {
                    (*l).is_captured = true;
                    let captured_ty = l.ty.clone();
                    let captured_name = local_ident.clone();
                    let offset_ident = if l.functional_depth > 0 {
                        let offset = this.local_functional_offset[l.functional_depth - 1];
                        i - offset
                    } else {
                        i
                    } as u8;
                    // MARK we're passing in a target depth of 0, huh?? that's global isnt it? our upvals dont exist there
                    Some((
                        resolve_upvalue(
                            &mut this.functional_states,
                            ident_byte,
                            offset_ident,
                            this.functional_depth,
                            l.functional_depth,
                            captured_ty,
                            &captured_name,
                        ),
                        is_upvalue,
                    ))
                } else {
                    let offset_ident = if this.functional_depth > 0 {
                        let offset = this.local_functional_offset[this.functional_depth - 1];
                        i - offset
                    } else {
                        i
                    } as u8;
                    Some((offset_ident as u8, false))
                };
            }
        }
    }
    None
}

/** check if upvalue is registered at this closest level and decend down until reach destination, registiner upvalues as we go if not already*/
fn resolve_upvalue(
    functional_states: &mut Vec<FunctionalState>,
    ident: u8,
    scoped_ident: u8,
    level: usize,
    target: usize,
    ty: crate::types::Type,
    name: &str,
) -> u8 {
    // `level` is a functional depth (1-based); the matching state lives at `level - 1`.
    let state = &mut functional_states[level - 1];
    let m = &mut state.up_values;
    for (u, i) in m.iter().enumerate() {
        if i.universal_ident == ident {
            return u as u8;
        }
    }
    // if level is equal to or no greater than target +1
    if level <= target + 1 {
        m.push(UpLocal {
            ident: scoped_ident,
            universal_ident: ident,
            neighboring: true,
            ty,
            name: name.to_string(),
        });
        (m.len() - 1) as u8
    } else {
        // drop(m);
        let higher = resolve_upvalue(
            functional_states,
            ident,
            scoped_ident,
            level - 1,
            target,
            ty.clone(),
            name,
        );
        let state = &mut functional_states[level - 1];
        let m = &mut state.up_values;
        m.push(UpLocal {
            ident: higher,
            universal_ident: ident,
            neighboring: false,
            ty,
            name: name.to_string(),
        });
        (m.len() - 1) as u8
        // resolve_upvalue(up_values, ident, level - 1, target)
    }
}

// fn resolve_upvalue(this: &mut Compiler, ident: &Box<String>) -> Result<Option<u8>, ErrorTuple> {
//     devnote!(this "resolve_upvalue");
//     if this.scope_depth == 0 {
//         return Ok(None);
//     }
//     if let Some(local) = resolve_local(this, ident)? {
//         return Ok(Some(add_upvalue(this, local, true)?));
//     }
//     if let Some(upvalue) = this.body.upvalues.iter().position(|u| u.0 == ident) {
//         return Ok(Some(upvalue as u8));
//     }
//     Ok(None)
// }

fn typing<'a, 'c: 'a>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    _ident_tuple: Option<(Ident, TokenCell)>,
) -> Catch {
    devnote!(this it "typing");
    if let Token::Colon = this.peek(it)? {
        // typing or self calling
        this.eat(it);
        this.store(it);
        let t = this.get_current()?;
        if let Token::ColonIdentifier(_target) = t {
            // method or type name
            todo!("fix this to use new variable parse track");
            // define_declaration(this, mc, f, it, ident_tuple)?;
        } else {
            todo!("typing");
            // self.error(SiltError::InvalidColonPlacement);
            // Statement::InvalidStatement
        }
    } else {
        // println!("we got here {}", ident_tuple.unwrap_or((0, (0, 0))).0);
        expression_statement(this, mc, f, it)?;
        // named_variable(this, f, it, can_assign)?;
        // define_declaration(this, f, it, ident_tuple)?;
    }
    Ok(())
}

#[allow(dead_code)]
fn define_declaration<'a, 'c: 'a>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    ident_tuple: Option<(Ident, TokenCell)>,
) -> Catch {
    devnote!(this it "define_declaration");
    this.store(it);
    let t = this.get_current()?;
    match t {
        Token::Assign => {
            // WRONG We need to just change the entre logic to just use the global var_stack path bt with a cute local guy
            expression_statement(this, mc, f, it)?;
        }
        // we can't increment what doesn't exist yet, like what are you even doing?
        Token::AddAssign
        | Token::SubAssign
        | Token::MultiplyAssign
        | Token::DivideAssign
        | Token::ModulusAssign => {
            // let tt = t.unwrap().clone(); // TODO
            // self.error(SiltError::InvalidAssignment(tt));
            // Statement::InvalidStatement
            todo!()
        }
        _ => this.emit_at(f, OpCode::NIL), // TODO are more then just declarations hitting this syntactic sugar?
    }
    define_variable(this, it, f, ident_tuple)?;
    Ok(())
}

fn define_variable<'a, 'c: 'a>(
    this: &mut Compiler,
    _it: &mut Peekable<Lexer>,
    f: FnRef,
    ident: Option<(Ident, TokenCell)>,
) -> Catch {
    devnote!(this _it "define_variable");

    if let Some(ident) = ident {
        this.emit(f, OpCode::DEFINE_GLOBAL { constant: ident.0 }, ident.1);
    }
    Ok(())
}

fn define_function<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    local: bool,
    _pre_ident: Option<usize>,
) -> Catch {
    let (ident, location) = if let &Token::Identifier(_) = this.peek(it)? {
        let (res, location) = this.pop(it);
        if let Token::Identifier(ident) = res? {
            (ident, location)
        } else {
            unreachable!()
        }
    } else {
        ("anonymous".to_string(), this.current_location)
    };

    // `function t.a.b()` (field) or `function t:m()` (method). The name is not a
    // plain variable binding — it assigns the closure into an existing table.
    if matches!(this.peek(it)?, Token::Dot | Token::Colon) {
        if local {
            // `local function t:m()` / `local function t.x()` are not valid Lua.
            return Err(this.error_at(SiltError::ExpectedToken(Token::OpenParen)));
        }
        return define_function_member(this, mc, f, it, ident, location);
    }

    let ident_clone = ident.clone();
    // `function f()` where `f` is a local (or an enclosing function's local) in
    // scope assigns that variable, as Lua does — the `local f  function f() … end`
    // forward-declaration idiom. It used to always define a global, leaving the
    // local nil.
    let existing_local = if local {
        None
    } else {
        resolve_local(this, it, &ident)
    };
    let global_ident = if existing_local.is_some() {
        None
    } else if local {
        // a real local at the top level too (it used to become a global there,
        // unlike `local x` and `local f = function`)
        //TODO should we warn? redefine_behavior(this,ident)?
        add_local(this, ident)?;
        None
    } else {
        Some((this.identifer_constant(mc, f, ident), location))
    };

    // A `local function f` may call itself: give the local its pre-scanned
    // signature before the body compiles, then the real one after.
    // (only when a local slot was really added: `function f` assigning an existing
    // local adds none, and `locals.last()` is then some other variable)
    #[allow(unused_variables)]
    let added_local = global_ident.is_none() && existing_local.is_none();
    #[cfg(feature = "typing")]
    if added_local {
        if let Some(sig) = this.tc.fn_sigs.get(&ident_clone).cloned() {
            if let Some(l) = this.locals.last_mut() {
                l.ty = crate::types::Type::Function(Some(Box::new(sig)));
            }
        }
    }

    build_function(this, mc, f, it, ident_clone.clone(), false, false, location.0)?;

    #[cfg(feature = "typing")]
    {
        let fty = this.tc.stack.last().cloned().unwrap_or_default();
        if added_local {
            if let Some(l) = this.locals.last_mut() {
                l.ty = fty;
            }
        } else if global_ident.is_some() {
            if let crate::types::Type::Function(Some(sig)) = fty {
                this.tc.fn_sigs.entry(ident_clone).or_insert(*sig);
            }
        }
    }

    match existing_local {
        Some((index, true)) => this.emit(f, OpCode::SET_UPVALUE { index }, location),
        Some((index, false)) => this.emit(f, OpCode::SET_LOCAL { index }, location),
        None => define_variable(this, it, f, global_ident)?,
    }
    // the body's last statement must not leak out as ours: `function b()
    // function c() x end end` would otherwise implicitly return from `b`
    this.last_was_expression = false;

    Ok(())
}

/// Compile `function base.a.b()` / `function base:m()`. We load `base`, walk any
/// intermediate `.field`s with TABLE_GET to reach the owning table, build the
/// closure, and TABLE_SET it into the final key. A `:` separator may only appear
/// before the last name and makes the function a method (implicit `self`). The
/// emitted sequence is stack-neutral: GET base + key constant + CLOSURE (+3) are
/// all consumed by TABLE_SET, so no trailing statement pop is needed.
fn define_function_member<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    base: String,
    location: TokenCell,
) -> Catch {
    devnote!(this it "define_function_member");
    // Push the receiver table.
    let (_setter, getter) = resolve_etters(this, mc, f, it, base);
    this.emit_at(f, getter);

    loop {
        let (sep_res, _) = this.pop(it);
        let is_method = matches!(sep_res?, Token::Colon);

        let (field_res, field_loc) = this.pop(it);
        let field = match field_res? {
            Token::Identifier(s) => s,
            _ => return Err(this.error_at(SiltError::ExpectedFieldIdentifier)),
        };
        this.current_location = field_loc;

        let more = matches!(this.peek(it)?, Token::Dot | Token::Colon);
        if more {
            if is_method {
                // a `:` is only legal immediately before the final name
                return Err(this.error_at(SiltError::ExpectedToken(Token::OpenParen)));
            }
            // descend into the intermediate table
            this.emit_identifer_constant_at(mc, f, field);
            this.emit_at(f, OpCode::TABLE_GET { depth: 1 });
        } else {
            // final component: key, closure, then assign
            this.emit_identifer_constant_at(mc, f, field.clone());
            build_function(this, mc, f, it, field, false, is_method, location.0)?;
            this.emit_at(f, OpCode::TABLE_SET { depth: 1 });
            break;
        }
    }
    Ok(())
}

/** builds function, implicit return specifices whether a nil is return or the last value popped */
fn build_function<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    ident: String,
    is_script: bool,
    is_method: bool,
    start_line: usize,
) -> Catch {
    // TODO this function could be called called rercursivelly due to the recursive decent nature of the parser, we should add a check to make sure we don't overflow the stack
    devnote!(this it "build_function");
    let mut f2 = FunctionObject::new(Some(ident), is_script);
    f2.start_line = start_line;
    // Nested functions share the enclosing compile's source index so a runtime
    // error inside them resolves back to the source they were written in.
    f2.source_index = this.current_source_index;
    f2.chunk_name = this.current_chunk_name.clone();
    let fr2 = &mut f2;
    // The enclosing statement may be mid-assignment (`set = function(v) x = v end`):
    // its setters sit on the var stacks. The body's own assignments swap/drain
    // those stacks, so without isolating them the outer setter was drained inside
    // the body and the outer assignment was silently lost.
    let saved_assign = this.save_assignment_state();
    begin_scope(this);
    begin_functional_scope(this);
    let mut arity = 0;
    // Colon-method definition: the implicit `self` occupies the first param slot
    // so the receiver passed by `t:m(...)` (pushed as arg 0 at the call site)
    // lands in it. It is a real local, just not written in the parameter list.
    if is_method {
        add_local(this, "self".to_string())?;
        arity += 1;
    }
    expect_token!(this it OpenParen);
    let mut patterns = Vec::new();
    if let Token::Identifier(_) | Token::VarArg | Token::OpenBrace | Token::OpenBracket = this.peek(it)? {
        arity += 1;
        patterns.extend(build_param(this, it)?);

        while let Token::Comma = this.peek(it)? {
            this.eat(it);
            arity += 1;
            if arity > 255 {
                // TODO we should use an arity value on the function object but let's make it only exist on compile time
                return Err(this.error_at(SiltError::TooManyParameters));
            }
            patterns.extend(build_param(this, it)?);
        }
    }
    // Consume the `)` that closes the parameter list. Historically this was left
    // for `block()` to trip over on its first statement, where the lenient parser
    // silently dropped it (as a no-op expression statement that happened to emit
    // the placeholder POP below); now that a stray `)` is a real error, close it here.
    expect_token!(this it CloseParen);

    // `function f(a: T): R` — optional return type(s); together with the typed
    // params this is the function's signature, recorded for its CLOSURE and
    // checked at every `return` in the body.
    #[cfg(feature = "typing")]
    let mut fn_sig = {
        let returns = if matches!(this.peek(it)?, Token::Colon) {
            this.eat(it);
            Some(this.parse_return_types(it)?)
        } else {
            None
        };
        let depth = this.functional_depth;
        let params: Vec<crate::types::Type> = this
            .locals
            .iter()
            .filter(|l| l.functional_depth == depth && l.ident.is_some())
            .map(|l| l.ty.clone())
            .collect();
        let variadic = this.is_vararg_function();
        if let Some(st) = this.functional_states.last_mut() {
            st.ret_types = returns.clone();
        }
        crate::types::FnSig {
            params,
            variadic,
            returns,
            ..Default::default()
        }
    };

    // A `local function f(...)` sets `local_declare_mode = true` in the enclosing
    // declaration; the body must not inherit it or its variable references compile
    // as fresh local declarations instead of gets. The phantom `)` statement used to
    // clear this (expression_statement ends with `local_declare_mode = false`); do it
    // explicitly here so the body starts in a clean, non-declaring context.
    this.local_declare_mode = false;

    // Every function body begins with a placeholder POP that the CALL opcode skips
    // over via its trailing `iterate()` (see lua.rs: it never actually runs). It used
    // to be emitted as a side effect of the phantom `)` statement described above;
    // emit it explicitly now that the `)` is consumed cleanly.
    this.emit_at(fr2, OpCode::POP);

    // pattern parameters are taken apart before the body
    for (src, p) in patterns {
        destructure::declare_from(this, mc, fr2, src, p)?;
    }

    // this.override_pop=true; // the function declare is inside our scope and it would trigger a pop
    block(this, mc, fr2, it)?;
    // Capture the exact `end` keyword line before emitting any more opcodes.
    // `block()` records the End token's line in `last_end_line` so we can store it
    // in the FunctionObject for hotswap range detection.
    fr2.end_line = this.last_end_line;
    fr2.arity=arity;

    if let &OpCode::RETURN(_) = fr2.chunk.code.last().unwrap() { //read_last_code
    } else {
        // only an expression statement's POP is ours to drop (after a block the
        // last POP is inside it)
        if this.last_was_expression {
            this.drop_last_if(fr2, &OpCode::POP);
        }
        // println!("impli {}",implicit_return);
        // TODO if last was semicolon we also push a nil
        // Check if implicit returns are enabled and last statement was an expression
        if this.language_flags.implicit_returns && this.last_was_expression {
            // Don't emit NIL, the last expression value(s) are already on the stack
            // If we have multiple expressions, they're all on the stack for multiple returns
        } else {
            this.emit_at(fr2, OpCode::NIL);
            // one nil, whatever count the last statement left (`local x, y = 1, 2`
            // sets 2, which would return `y, nil`)
            this.set_expression_count(1);
        }
        print_var_stack(&this.var_stack);
        devout!(
            "{} {}",
            "=============================== return is".purple(),
            this.get_expression_count()
        );
        #[cfg(feature = "typing")]
        {
            this.tc.implicit_return = true;
        }
        this.emit_at(fr2, OpCode::RETURN(this.get_expression_count()));
        #[cfg(feature = "typing")]
        {
            this.tc.implicit_return = false;
        }
        this.set_expression_count(0);
    }

    // TODO why do we need to eat again? This prevents an expression_statement of "End" being called but block should have eaten it?
    // if let Token::End = this.peek()? {
    //     this.eat();
    // }

    end_scope(this, fr2, true);
    let state = end_functional_scope(this);
    this.restore_assignment_state(saved_assign);
    // When we're done compiling the function object we drop the current body function back in and push the compiled func as a constant within that body
    // this.swap_function(&mut sidelined_func);
    // swap(f, &mut sidelined_func);
    f2.upvalue_count = state.up_values.len() as u8;
    f2.is_variadic = state.vararg > 0;
    f2.varidic_index = if state.vararg > 0 {
        state.vararg - 1
    } else {
        0
    };

    let func_value = Value::Function(Gc::new(mc, f2));
    if true {
        // need closure
        let constant = this.write_constant(f, func_value);
        #[cfg(feature = "typing")]
        {
            // Could this literal leave the VM as a snippet? Decided now, from what it
            // captured and referenced, and carried on its signature. Its global
            // references also count against the enclosing function's own verdict.
            fn_sig.snippet = this.tc_snippet_verdict(&state);
            if let Some(parent) = this.functional_states.last_mut() {
                for g in &state.referenced_globals {
                    if !parent.referenced_globals.contains(g) {
                        parent.referenced_globals.push(g.clone());
                    }
                }
            }
            this.tc.pending_sig = Some(fn_sig);
        }
        this.emit_at(f, OpCode::CLOSURE { constant });
        // emit upvalues

        for val in state.up_values.iter() {
            // TODO is it worth specifying difference between first function enclosure from higher functional enclosure?
            this.emit_at(
                f,
                OpCode::REGISTER_UPVALUE {
                    index: val.ident,
                    neighboring: val.neighboring,
                },
            );
        }
    } else {
        // no closure needed
        // this.constant_at(f, func_value);
    }

    Ok(())
}

/// One parameter. A pattern (`function f({x, y})`) takes the argument's slot
/// and is returned, to be read at the top of the body.
fn build_param(
    this: &mut Compiler,
    it: &mut Peekable<Lexer>,
) -> Result<Option<(usize, destructure::Pattern)>, ErrorTuple> {
    if matches!(this.peek(it)?, Token::OpenBrace | Token::OpenBracket) {
        let p = destructure::parse_pattern(this, it)?;
        let slot = destructure::add_pattern_slot(this)?;
        // `{x, y}: Point` types the whole argument
        #[cfg(feature = "typing")]
        if matches!(this.peek(it)?, Token::Colon) {
            let ty = parse_type_annotation(this, it)?;
            if let Some(local) = this.locals.last_mut() {
                local.ty = ty;
            }
        }
        return Ok(Some((slot, p)));
    }
    let (res, _) = this.pop(it);
    match res? {
        Token::Identifier(ident) => {
            add_local(this,  ident)?;
            // typed parameter `function f(a: number)` — record on the param local
            #[cfg(feature = "typing")]
            if matches!(this.peek(it)?, Token::Colon) {
                let ty = parse_type_annotation(this, it)?;
                if let Some(local) = this.locals.last_mut() {
                    local.ty = ty;
                }
            }
        }
        Token::VarArg => {
            if this.is_vararg_function() {
                devout!("{} {}", "TIME TO ERROR".blue(), this.functional_depth);
                return Err(this.error_at(SiltError::InvalidVarArgParam));
            }

            this.set_vararg();
            // NOTE: the `...` parameter deliberately does NOT reserve a local
            // slot. At runtime the variadic overflow lives below the frame base
            // (see CallFrame::get_varargs), so body locals must be numbered
            // contiguously right after the fixed params with no phantom gap.
            // add_local(this,  "...".to_string())?;
        }
        _ => {
            return Err(this.error_at(SiltError::ExpectedLocalIdentifier));
        }
    }
    Ok(None)
}

/// set flags to track statement properties, used in statement() and  declaration_keyword()
fn pre_statement(this: &mut Compiler) {
    // Most statements are not expressions, so reset the flag
    this.last_was_expression = false;
    this.set_expression_count(1);
    // we can now set multivars again, x,y=...
    this.set_can_multivar_set(true);
}

fn statement<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
) -> Catch {
    devnote!(this it "statement");

    pre_statement(this);

    let is_continue = matches!(this.peek(it)?, Token::Identifier(name) if name == "continue")
        && is_continue_statement(it);
    match this.peek(it)? {
        _ if is_continue => continue_statement(this, f, it)?,
        Token::Print => print(this, mc, f, it)?,
        Token::If => if_statement(this, mc, f, it)?,
        Token::Do => {
            this.eat(it);
            begin_scope(this);
            block(this, mc, f, it)?;
            end_scope(this, f, false);
        }
        Token::While => while_statement(this, mc, f, it)?,
        Token::Repeat => repeat_statement(this, mc, f, it)?,
        Token::Break => break_statement(this, f, it)?,
        Token::For => for_statement(this, mc, f, it)?,
        Token::Return => return_statement(this, mc, f, it)?,
        // Token::OpenBrace => block(this),
        Token::ColonColon => set_goto_label(this, f, it)?,
        Token::Goto => goto_statement(this, f, it)?,
        Token::SemiColon => {
            this.eat(it);
            // TODO ???
        }
        // Token::End => {
        //     // this.eat();
        //     // TODO ???
        // }
        _ => {
            expression_statement(this, mc, f, it)?; // sets last_was_expression
            return Ok(());
        }
    }
    // a block statement (`if`, `while`, `do` …) is not an expression, whatever its
    // body ended with: implicit return must not drop the POP inside its last branch
    // (that left the `if`'s jump past the end of the code)
    this.last_was_expression = false;

    Ok(())
}

fn block<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
) -> Catch {
    devnote!(this it "block");
    // Inline the block-until-end loop so we can capture the End token's line number
    // directly from the lexer before consuming it.  This gives the hotswap engine the
    // precise source line of the closing `end` keyword for each function body.
    loop {
        match it.peek() {
            Some(Ok((Token::End, triple))) => {
                this.last_end_line = triple.line;
                this.eat(it);
                break;
            }
            Some(Ok((Token::Comment, _))) => {
                // This loop peeks the raw iterator (to read `end`'s line for hotswap),
                // so it must skip comments itself — otherwise a body of only comments
                // falls through to `declaration` and trips on the `end`.
                it.next();
            }
            Some(Ok((Token::EOF, _))) | None => {
                return Err(this.error_at(SiltError::UnterminatedBlock));
            }
            Some(Err(e)) => {
                let err = ErrorTuple {
                    code: e.code.clone(),
                    location: e.location,
                    end: e.end,
                };
                return Err(err);
            }
            _ => {
                declaration(this, mc, f, it)?;
            }
        }
    }

    Ok(())
}

/** lower scope depth */
fn begin_scope(this: &mut Compiler) {
    this.scope_depth += 1;
}

/** Descend into a function's scope and start a new upvalue vec representing required values a level above us */
fn begin_functional_scope(this: &mut Compiler) {
    this.functional_depth += 1;
    this.functional_states.push(FunctionalState::new());
    // Slot of a local in this function = its index in `locals` minus this offset, with
    // slot 0 reserved for the function itself. `locals.len() - 1` is exactly that base.
    // (The previous formula summed earlier offsets and so double-counted them, giving
    // off-by-one slots for any function nested three or more levels deep that captured
    // a grandparent's local.)
    this.local_functional_offset
        .push(this.locals.len().saturating_sub(1));
    this.local_offset.push(this.local_count);
    this.local_count = 1;
}

/** raise scope depth and dump lowest locals off the imaginary stack */
fn end_scope(this: &mut Compiler, f: FnRef, skip_code: bool) {
    this.scope_depth -= 1;

    let mut last_was_pop = true;
    let mut count = 0;
    let mut v = vec![];
    while !this.locals.is_empty() && this.locals.last().unwrap().depth > this.scope_depth {
        let l = this.locals.pop().unwrap();
        this.local_count -= 1;
        if l.is_captured {
            if last_was_pop {
                v.push(count);
                count = 0;
            }
            last_was_pop = false;
            count += 1;
        } else {
            if !last_was_pop {
                v.push(count);
                count = 0;
            }
            last_was_pop = true;
            count += 1;
        }
    }
    if count > 0 {
        v.push(count);
    }
    // if we're not dealing with upvalues and we're skipping code due to functional scope our stack will get moved off anyway
    if skip_code {
        //&& v.len() <= 1 {
        return;
    }

    // index 0 is always OP_POPS but could be count of 0 if the first local is captured. Otherwise we can safely stagger even as pop, odds as close
    v.iter().enumerate().for_each(|(i, c)| {
        if i % 2 == 0 {
            this.emit_at(f, OpCode::POPS(*c));
        } else {
            this.emit_at(f, OpCode::CLOSE_UPVALUES(*c));
        }
    });
}

/** raise functional depth */
fn end_functional_scope(this: &mut Compiler) -> FunctionalState {
    this.functional_depth -= 1;
    this.local_functional_offset.pop();
    this.local_count = match this.local_offset.pop() {
        Some(v) => v,
        None => 1,
    };

    this.functional_states.pop().unwrap()
}

fn if_statement<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
) -> Catch {
    devnote!(this it "if_statement");
    this.eat(it);
    expression(this, mc, f, it, false)?;
    // `if x then` / `if x ~= nil then` / `if type(x) == "…" then` refine `x`
    // inside the branches (restored at the end).
    #[cfg(feature = "typing")]
    let narrow = this.tc_narrow_from_condition(f);
    expect_token!(this it Then);
    let skip_if = this.emit_index(f, OpCode::POP_AND_GOTO_IF_FALSE(0));
    #[cfg(feature = "typing")]
    if let Some(n) = &narrow {
        this.tc_narrow_then(n);
    }
    scope_and_block_until!(this, mc, f, it, End | Else | ElseIf);
    // this.emit_at(OpCode::POP); // pop the if compare again as we skipped the pop from before
    match this.peek(it)? {
        Token::Else => {
            this.eat(it);
            #[cfg(feature = "typing")]
            if let Some(n) = &narrow {
                this.tc_narrow_else(n);
            }
            let skip_else = this.emit_index(f, OpCode::FORWARD(0));
            this.patch(f, skip_if)?; // patch to fo AFTER the forward so we actually run the else block
            scope_and_block_until!(this, mc, f, it, End);
            this.patch(f, skip_else)?;
            expect_token!(this it End);
        }
        Token::ElseIf => {
            // Once this branch's block has run, jump over the rest of the
            // elseif/else chain (same role as `skip_else` in the Else arm).
            let skip_chain = this.emit_index(f, OpCode::FORWARD(0));
            #[cfg(feature = "typing")]
            if let Some(n) = &narrow {
                this.tc_narrow_else(n);
            }
            this.patch(f, skip_if)?; // false condition -> start of the elseif
            // Do NOT eat the `elseif` token here: the recursive if_statement's
            // own leading eat() consumes it exactly as it would an `if`. Eating
            // it twice would swallow the first token of the elseif condition.
            // The recursion also consumes the single closing `end` for the chain.
            if_statement(this, mc, f, it)?;
            this.patch(f, skip_chain)?; // lands just past the whole chain
        }
        _ => {
            this.patch(f, skip_if)?;
            // a plain `if ... then ... end` must consume its own `end`.
            // build_block_until! stops AT the `end` without eating it; if we
            // leave it, the enclosing block feeds `end` to expression_statement,
            // which emits a stray POP (corrupting a live local) and closes the
            // wrong scope. The Else arm already eats its `end` via expect_token.
            expect_token!(this it End);
        }
    }
    #[cfg(feature = "typing")]
    if let Some(n) = &narrow {
        this.tc_narrow_end(n);
    }
    Ok(())
}

/// Record the current `local_count` as a loop's break-unwind base.
fn begin_loop(this: &mut Compiler) {
    this.loops.push(LoopCtx {
        base_local_count: this.local_count,
        break_jumps: vec![],
        body_depth: this.scope_depth,
        continue_jumps: vec![],
        is_repeat: false,
        repeat_continues: vec![],
    });
}

/// Land every pending `continue` of the innermost loop here: the end of the body,
/// after its scope's pops. Not used by `repeat`, whose continues go to the condition.
fn patch_continues(this: &mut Compiler, f: FnRef) -> Catch {
    let jumps = match this.loops.last_mut() {
        Some(ctx) => std::mem::take(&mut ctx.continue_jumps),
        None => return Ok(()),
    };
    for idx in jumps {
        this.patch(f, idx)?;
    }
    Ok(())
}

/// Is the `continue` name at the head of the token stream a statement? It is a plain
/// identifier in Lua, so it stays one when used like a variable (`continue = 1`,
/// `continue.x`, `continue(...)`, `continue + 1`).
fn is_continue_statement(it: &Peekable<Lexer>) -> bool {
    let mut ahead = it.clone();
    ahead.next(); // the name itself
    loop {
        return match ahead.next() {
            Some(Ok((Token::Comment, _))) => continue,
            Some(Ok((t, _))) => !matches!(
                t,
                Token::Assign
                    | Token::Dot
                    | Token::Colon
                    | Token::ColonIdentifier(_)
                    | Token::Comma
                    | Token::OpenParen
                    | Token::OpenBracket
                    | Token::OpenBrace
                    | Token::StringLiteral(_)
                    | Token::ArrowFunction
                    | Token::Op(_)
                    | Token::AddAssign
                    | Token::SubAssign
                    | Token::MultiplyAssign
                    | Token::DivideAssign
                    | Token::ModulusAssign
                    | Token::PowerAssign
                    | Token::FloorDivideAssign
                    | Token::ConcatAssign
            ),
            _ => true,
        };
    }
}

/// `continue`: drop the current iteration's locals (closing captured ones, exactly
/// as the body's `end_scope` would) and jump to the end of the body.
fn continue_statement(this: &mut Compiler, f: FnRef, it: &mut Peekable<Lexer>) -> Catch {
    devnote!(this it "continue_statement");
    this.eat(it); // 'continue'
    let (body_depth, is_repeat) = match this.loops.last() {
        Some(c) => (c.body_depth, c.is_repeat),
        None => {
            return Err(this.error_at(SiltError::InvalidTokenPlacement(Token::Identifier(
                "continue".into(),
            ))))
        }
    };
    // `repeat` keeps the body's own locals for its `until` condition; only blocks
    // nested inside the body are unwound.
    let keep_depth = if is_repeat { body_depth + 1 } else { body_depth };
    // Same POPS / CLOSE_UPVALUES runs as `end_scope`, without ending the scope.
    let mut runs: Vec<(bool, u8)> = vec![];
    for l in this.locals.iter().rev().take_while(|l| l.depth > keep_depth) {
        match runs.last_mut() {
            Some((captured, n)) if *captured == l.is_captured => *n += 1,
            _ => runs.push((l.is_captured, 1)),
        }
    }
    for (captured, n) in runs {
        this.emit_at(f, if captured { OpCode::CLOSE_UPVALUES(n) } else { OpCode::POPS(n) });
    }
    if is_repeat {
        let live = this.locals.iter().filter(|l| l.depth == body_depth + 1).count();
        let nils = this.emit_index(f, OpCode::NILS(0));
        let idx = this.emit_index(f, OpCode::FORWARD(0));
        let ctx = this.loops.last_mut().unwrap();
        ctx.repeat_continues.push((nils, live));
        ctx.continue_jumps.push(idx);
    } else {
        let idx = this.emit_index(f, OpCode::FORWARD(0));
        this.loops.last_mut().unwrap().continue_jumps.push(idx);
    }
    Ok(())
}

/// Patch every pending `break` to the current position (the loop exit) and pop
/// the loop context.
fn end_loop(this: &mut Compiler, f: FnRef) -> Catch {
    if let Some(ctx) = this.loops.pop() {
        for idx in ctx.break_jumps {
            this.patch(f, idx)?;
        }
    }
    Ok(())
}

/// `break`: unwind the loop's runtime slots and jump (forward) to the loop exit,
/// recorded for patching by `end_loop`.
fn break_statement(this: &mut Compiler, f: FnRef, it: &mut Peekable<Lexer>) -> Catch {
    devnote!(this it "break_statement");
    this.eat(it); // 'break'
    let base = match this.loops.last() {
        Some(c) => c.base_local_count,
        None => return Err(this.error_at(SiltError::InvalidTokenPlacement(Token::Break))),
    };
    let unwind = this.local_count.saturating_sub(base);
    if unwind > 0 {
        this.emit_at(f, OpCode::POPS(unwind as u8));
    }
    let idx = this.emit_index(f, OpCode::FORWARD(0));
    this.loops.last_mut().unwrap().break_jumps.push(idx);
    Ok(())
}

/// `repeat <body> until <cond>` — run the body, then test. The body's scope stays
/// open while `cond` is compiled so `until` can see locals declared in the body.
fn repeat_statement<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
) -> Catch {
    devnote!(this it "repeat_statement");
    this.eat(it); // 'repeat'
    let loop_start = this.get_chunk_size(f);
    begin_loop(this);
    this.loops.last_mut().unwrap().is_repeat = true;
    begin_scope(this);
    let base = this.local_count;
    build_block_until_then_eat!(this, mc, f, it, Until);
    // A `continue` lands on the condition. Locals declared after it were never
    // pushed on that path, so it pads their slots with nil first.
    if let Some(ctx) = this.loops.last_mut() {
        let total = this.local_count - base;
        let pads = std::mem::take(&mut ctx.repeat_continues);
        for (nils, live) in pads {
            this.change_code(f, nils, OpCode::NILS((total - live) as u8));
        }
    }
    patch_continues(this, f)?;
    // `until` condition is evaluated with the body's locals still in scope.
    expression(this, mc, f, it, false)?;
    let body_locals = (this.local_count - base) as u8;
    // cond TRUE -> stop (jump to exit); cond FALSE -> repeat. GOTO_IF_TRUE peeks,
    // so each path pops the bool (and any body locals) before continuing.
    let exit_jump = this.emit_index(f, OpCode::GOTO_IF_TRUE(0));
    this.emit_at(f, OpCode::POP); // drop cond (repeat path)
    if body_locals > 0 {
        this.emit_at(f, OpCode::POPS(body_locals));
    }
    this.emit_rewind(f, loop_start);
    this.patch(f, exit_jump)?; // exit path lands here
    this.emit_at(f, OpCode::POP); // drop cond
    if body_locals > 0 {
        this.emit_at(f, OpCode::POPS(body_locals));
    }
    // runtime pops already emitted on both paths; just reconcile compile-time state
    end_scope(this, f, true);
    end_loop(this, f)?;
    Ok(())
}

fn while_statement<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
) -> Catch {
    devnote!(this it "while_statement");
    this.eat(it);
    let loop_start = this.get_chunk_size(f);
    expression(this, mc, f, it, false)?;
    expect_token!(this it Do);
    let exit_jump = this.emit_index(f, OpCode::POP_AND_GOTO_IF_FALSE(0));
    begin_loop(this);
    // Scope the body so locals declared inside are popped each iteration (before
    // the rewind) instead of leaking and shifting slot indices.
    begin_scope(this);
    build_block_until_then_eat!(this, mc, f, it, End);
    end_scope(this, f, false);
    patch_continues(this, f)?;
    this.emit_rewind(f, loop_start);
    this.patch(f, exit_jump)?;
    end_loop(this, f)?;
    Ok(())
}

/**
 * Put iterator, start, and either step expression or 1 constant on to stack.
 * Evaluate if iterator is less than or equal to end value, if not run block and push iterator to that block's stack
 * At end of block increment iterator by step value and rewind
 * Re-evaluate and if iterator is greater than end value, forward to immediately after end of block
 */
fn for_statement<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
) -> Catch {
    devnote!(this it "for_statement");
    this.eat(it);
    // `for _, {x, y} in …` / `for [a, b] in …`
    if matches!(this.peek(it)?, Token::OpenBrace | Token::OpenBracket) {
        let p = destructure::parse_pattern(this, it)?;
        return generic_for_statement(this, mc, f, it, Binder::Pattern(p));
    }
    let pair = this.pop(it);
    let t = pair.0?;
    if let Token::Identifier(ident) = t {
        // Disambiguate numeric `for i = …` from generic `for k[,v…] in …`:
        // a numeric loop has `=` after the single name, generic has `,` or `in`.
        if matches!(this.peek(it)?, Token::Comma | Token::In) {
            return generic_for_statement(this, mc, f, it, Binder::Name(ident));
        }
        // let offset = this.local_functional_offset[this.functional_depth - 1];
        // capture base BEFORE the hidden control slots so `break` unwinds them too
        begin_loop(this);
        let _iterator = add_local_placeholder(this)?; // reserve iterator with placeholder
        expect_token!(this it Assign);
        add_local_placeholder(this)?; // reserve end value with placeholder
        add_local_placeholder(this)?; // reserve step value with placeholder
        // The `,` separating start/limit/step is the loop's own, NOT a multi-assign
        // target list — disable multivar detection so `named_variable` (a variable or
        // `#a` start) doesn't gobble the comma. Restored before the body.
        let prev_multivar = this.can_multivar_set;
        this.set_can_multivar_set(false);
        expression_single(this, mc, f, it, false)?; // expression for iterator
        expect_token!(this it Comma);
        expression_single(this, mc, f, it, false)?; // expression for end value

        // let exit_jump = this.emit_index(OpCode::GOTO_IF_FALSE(0));
        // this.emit_at(OpCode::POP);
        // either we have an expression for the step or we set it to 1i
        if let Token::Comma = this.peek(it)? {
            this.eat(it);
            expression_single(this, mc, f, it, false)?;
        } else {
            this.constant_at(f, Value::Integer(1))
        };
        this.set_can_multivar_set(prev_multivar);
        let for_start = this.emit_index(f, OpCode::FOR_NUMERIC(0));
        // this.emit_at(OpCode::GET_LOCAL { index: iterator });
        // let loop_start = this.get_chunk_size();
        // compare iterator to end value
        // this.emit_at(OpCode::GET_LOCAL { index: comparison });
        // this.emit_at(OpCode::EQUAL);
        // let exit_jump = this.emit_index(OpCode::GOTO_IF_TRUE(0));
        // this.emit_at(OpCode::POP);
        expect_token!(this it Do);
        begin_scope(this);
        add_local(this, ident)?; // we add the local inside the scope which was actually added on by the for opcode already
        build_block_until_then_eat!(this, mc, f, it, End);
        let body_end = this.get_chunk_size(f);
        end_scope(this, f, false);
        // Fold the body scope's own POPS (the loop variable and body locals) into
        // FORLOOP: one dispatch per iteration fewer. Only when end_scope emitted
        // exactly that op, so whatever jumps to the body end (an `if`'s exit, a
        // `goto` label) lands on FORLOOP at the same index.
        // A `continue` has already popped its locals and lands on FORLOOP, so the fold
        // (which makes FORLOOP do the popping) is skipped for loops that use one.
        let has_continue = this.loops.last().is_some_and(|c| !c.continue_jumps.is_empty());
        let emitted_one = this.get_chunk_size(f) == body_end + 1 && !has_continue;
        let pop = match f.chunk.code.last() {
            Some(&OpCode::POPS(n)) if emitted_one => {
                f.chunk.drop_last();
                n
            }
            _ => 0,
        };

        // Fused loop tail: increment + bound-check + (push loop var & rewind) in one op.
        // It rewinds to the body start (just past FOR_NUMERIC), so the top check runs
        // only once on entry; FORLOOP drives every subsequent iteration.
        patch_continues(this, f)?;
        this.emit_forloop(f, for_start + 1, pop);
        this.patch(f, for_start)?;
        this.force_stack_pop(f, 3);
        // break jumps land here, after the hidden control slots are reclaimed
        end_loop(this, f)?;
        Ok(())
    } else {
        Err(this.error_at(SiltError::ExpectedLocalIdentifier))
    }
}

/// Generic `for v1[,v2…] in explist do block end`. `explist` yields the
/// iteration triple `(iterator, state, control)` (padded/truncated to 3); the
/// `FOR_GENERIC` opcode drives it. Mirrors the numeric-for stack discipline: the
/// 3 control values are hidden locals reclaimed after the loop, and each
/// iteration pushes the loop variables which `end_scope` pops before the rewind.
/// A generic `for` variable or arrow parameter: a name, or a pattern taking the
/// value apart.
enum Binder {
    Name(String),
    Pattern(destructure::Pattern),
}

fn generic_for_statement<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    first: Binder,
) -> Catch {
    devnote!(this it "generic_for_statement");
    // capture the break-unwind base before the hidden control slots
    begin_loop(this);
    // collect loop variable names
    let mut names = vec![first];
    while matches!(this.peek(it)?, Token::Comma) {
        this.eat(it);
        if matches!(this.peek(it)?, Token::OpenBrace | Token::OpenBracket) {
            names.push(Binder::Pattern(destructure::parse_pattern(this, it)?));
            continue;
        }
        let (res, _) = this.pop(it);
        match res? {
            Token::Identifier(n) => names.push(Binder::Name(n)),
            other => return Err(this.error_at(SiltError::InvalidTokenPlacement(other))),
        }
    }
    expect_token!(this it In);
    // reserve the 3 hidden control slots: iterator, state, control
    add_local_placeholder(this)?;
    add_local_placeholder(this)?;
    add_local_placeholder(this)?;
    // evaluate the iterator expression list, forcing it to exactly 3 values
    this.set_can_multivar_set(false);
    this.set_expression_count(1);
    this.expected_multi = 3;
    expression(this, mc, f, it, false)?;
    this.set_can_multivar_set(true);
    let remainder = 3 - this.get_expression_count() as isize;
    match remainder.cmp(&0) {
        Ordering::Greater => match f.chunk.read_last_code() {
            // a trailing call can spread to fill the missing slots
            OpCode::CALL(u, _, v) if !this.grouped => {
                let (u, v) = (*u, *v);
                f.chunk.patch_last(OpCode::CALL(u, (remainder + 1) as u8, v));
            }
            _ => this.emit_at(f, OpCode::NILS(remainder as u8)),
        },
        Ordering::Less => this.emit_at(f, OpCode::POPS((-remainder) as u8)),
        Ordering::Equal => {}
    }
    expect_token!(this it Do);
    let count = names.len() as u8;
    let for_start = this.emit_index(f, OpCode::FOR_GENERIC { count, exit: 0 });
    begin_scope(this);
    let mut patterns = Vec::new();
    for n in names {
        match n {
            Binder::Name(n) => {
                add_local(this, n)?;
            }
            Binder::Pattern(p) => patterns.push((destructure::add_pattern_slot(this)?, p)),
        }
    }
    // each pass takes its patterns apart before the body
    for (src, p) in patterns {
        destructure::declare_from(this, mc, f, src, p)?;
    }
    build_block_until_then_eat!(this, mc, f, it, End);
    end_scope(this, f, false); // pop the loop variables each iteration
    patch_continues(this, f)?;
    this.emit_rewind(f, for_start);
    this.patch(f, for_start)?; // exit lands just past the rewind
    this.force_stack_pop(f, 3); // reclaim iterator/state/control
    end_loop(this, f)?;
    Ok(())
}

fn return_statement<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
) -> Catch {
    this.set_can_multivar_set(false);
    devnote!(this it "return_statement");
    devout!("{} {}", "HERE".on_red(), this.get_expression_count());
    this.eat(it);
    if let Token::End | Token::Else | Token::ElseIf | Token::SemiColon | Token::EOF =
        this.peek(it)?
    {
        this.emit_at(f, OpCode::NIL);
    } else {
        // a `...` that does not end the list gives one value
        let saved_multi = this.expected_multi;
        this.expected_multi = 1;
        let r = expression(this, mc, f, it, false);
        this.expected_multi = saved_multi;
        r?;
        // expression() will set this.expression_count to the number of comma-separated expressions
    }
    this.set_can_multivar_set(true);

    // the last value stands for any number (RETURN_OPEN)
    let mut open = false;
    // `return ...` / `return a, ...`: every vararg, counted by the RETURN from
    // where VARARG left them (count MULTIRET). A script's return yields one.
    if !this.grouped && matches!(f.chunk.read_last_code(), OpCode::VARARG { .. }) {
        if this.is_trailing_vararg() {
            this.set_trailing_vararg(false);
        }
        let count = if f.is_script { 1 } else { crate::code::MULTIRET };
        f.chunk.patch_last(OpCode::VARARG { is_arg: false, count });
        open = !f.is_script;
        #[cfg(feature = "typing")]
        if !f.is_script {
            this.tc_open_unknown();
        }
    }

    // `return f(...)` with a single call expression is a tail call: the callee
    // replaces this frame. Only inside functions — the root chunk's frame is
    // what `process` returns from. The call's `multi` is 0 here (an inner call
    // marked MULTIRET is never the last op), so no information is lost.
    // `return a, f()`: a call ending a longer list returns all its results too
    // (Lua). RETURN_OPEN counts them from where the call left them. A script's
    // own return yields one value, so it is left alone.
    if this.get_expression_count() > 1 && !f.is_script && !this.grouped {
        if let OpCode::CALL(a, 0, v) = *f.chunk.read_last_code() {
            f.chunk.patch_last(OpCode::CALL(a, crate::code::MULTIRET, v));
            open = true;
            #[cfg(feature = "typing")]
            this.tc_open_last_call();
        }
    }
    // `return (f())` gives one value, so it is an ordinary call
    if this.get_expression_count() == 1 && !f.is_script && !this.grouped {
        match *f.chunk.read_last_code() {
            OpCode::CALL(a, 0, v) => {
                f.chunk.patch_last(OpCode::TAILCALL(a, v));
                // the frame returns every result of the call. A Lua callee takes
                // over the frame and never reaches the RETURN; a native leaves its
                // results open for it.
                open = true;
                #[cfg(feature = "typing")]
                this.tc_open_last_call();
            }
            OpCode::GET_LOCAL { index } => f.chunk.patch_last(OpCode::RETURN_LOCAL { index }),
            _ => {}
        }
    }

    // For multiple return values, all expressions are already on the stack
    let n = this.get_expression_count();
    this.emit_at(f, if open { OpCode::RETURN_OPEN(n) } else { OpCode::RETURN(n) });
    Ok(())
}

fn set_goto_label(this: &mut Compiler, f: FnRef, it: &mut Peekable<Lexer>) -> Catch {
    devnote!(this it "goto_label");
    this.eat(it);
    let token = this.pop(it).0?;
    if let Token::Identifier(ident) = token {
        this.labels.insert(ident, this.get_chunk_size(f));
    } else {
        return Err(this.error_at(SiltError::ExpectedLabelIdentifier));
    }
    Ok(())
}

fn goto_statement(this: &mut Compiler, f: FnRef, it: &mut Peekable<Lexer>) -> Catch {
    devnote!(this it "goto_statement");
    this.eat(it);
    let token = this.pop(it).0?;
    if let Token::Identifier(ident) = token {
        let size = this.get_chunk_size(f);
        resolve_goto(this, f, &*ident, size, None)?;
        // match this.labels.get(ident) {
        //     Some(i) => {
        //         let c = this.chunk.code.len();
        //         let o = *i;
        //         if c > o {
        //             let offset = c - o;
        //             if offset > u16::MAX as usize {
        //                 return Err(this.error_at(SiltError::TooManyOperations));
        //             }
        //             this.emit_at(OpCode::REWIND(offset as u16));
        //         } else {
        //             let offset = o - c;
        //             if offset > u16::MAX as usize {
        //                 return Err(this.error_at(SiltError::TooManyOperations));
        //             }
        //             this.emit_at(OpCode::FORWARD(offset as u16));
        //         }
        //     }
        //     None => {
        //         let index = this.emit_index(OpCode::FORWARD(0));
        //         this.pending_gotos.push((ident, index));
        //         // this.labels.insert(*ident, index);
        //     }
        // }
    } else {
        return Err(this.error_at(SiltError::ExpectedGotoIdentifier));
    }

    // n end_scope(this: &mut Compiler) {
    //     this.scope_depth -= 1;
    //     let mut i = 0;
    //     while !this.locals.is_empty() && this.locals.last().unwrap().depth > this.scope_depth {
    //         this.locals.pop();
    //         i += 1;
    //     }
    //     this.emit_at(OpCode::POPN(i));
    // }

    Ok(())
}

fn resolve_goto(
    this: &mut Compiler,
    f: FnRef,
    ident: &str,
    op_count: usize,
    replace: Option<(usize, TokenCell)>,
) -> Catch {
    match this.labels.get(ident) {
        Some(i) => {
            let c = op_count;
            let o = *i;
            let code = if c > o {
                let offset = c - o;
                if offset > u16::MAX as usize {
                    return Err(this.error_at(SiltError::TooManyOperations));
                }
                OpCode::REWIND(offset as u16)
            } else {
                let offset = o - c;
                if offset > u16::MAX as usize {
                    return Err(this.error_at(SiltError::TooManyOperations));
                }
                OpCode::FORWARD(offset as u16)
            };

            match replace {
                Some((i, _)) => {
                    this.change_code(f, i, code);
                }
                None => {
                    this.emit_at(f, code);
                }
            }
        }
        None => match replace {
            Some((_i, location)) => {
                return Err(this.error_syntax(SiltError::UndefinedLabel(ident.to_owned()), location))
            }
            None => {
                let index = this.emit_index(f, OpCode::FORWARD(0));
                this.pending_gotos
                    .push((ident.to_owned(), index, this.current_location));
            } // this.labels.insert(*ident, index);
        },
    };
    Ok(())
}

#[allow(dead_code)]
fn final_resolve_goto(this: &mut Compiler) {
    this.pending_gotos
        .iter()
        .for_each(|(_ident, _index, _location)| {});
}

#[allow(dead_code)]
fn goto_scope_skip(this: &mut Compiler, f: FnRef) {
    if this.locals.is_empty() {
        return;
    }
    let mut i = 0;
    this.locals
        .iter()
        .rev()
        .take_while(|l| l.depth > this.scope_depth)
        .for_each(|_| {
            i += 1;
        });

    this.emit_at(f, OpCode::POPS(i));
}

fn expression<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    skip_step: bool,
) -> Catch {
    devnote!(this it "expression");
    this.parse_precedence(mc, f, it, Precedence::Assignment, skip_step)?;

    while let Token::Comma = this.peek(it)? {
        // only a final `...` spreads: before a comma it gives one value
        if !this.grouped && matches!(f.chunk.read_last_code(), OpCode::VARARG { .. }) {
            f.chunk.patch_last(OpCode::VARARG { is_arg: false, count: 1 });
            this.set_trailing_vararg(false);
        }
        add!(this);
        devout!("{}", "COMMAS".on_red());
        this.eat(it);
        devout!(
            "===================exp count {}",
            this.get_expression_count()
        );
        this.parse_precedence(mc, f, it, Precedence::Assignment, false)?;
    }

    Ok(())
}

/// Walk through expression precedence but stop at commas, used by arguments, and table building
fn expression_single<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    skip_step: bool,
) -> Catch {
    devnote!(this it "expression_single");
    this.parse_precedence(mc, f, it, Precedence::Assignment, skip_step)?;
    Ok(())
}

#[allow(dead_code)]
fn next_expression<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
) -> Catch {
    devnote!(this it "next_expression");
    this.eat(it);
    expression(this, mc, f, it, false)?;
    Ok(())
}

fn expression_statement<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
) -> Catch {
    devnote!(this it "expression_statement");
    devout!(
        "{} {}",
        "At (expression statement start)".on_cyan(),
        this.get_expression_count()
    );
    // let i = it.peek().unwrap();
    // let i2 = (*i).clone()?;
    // let i3 = i2.0.clone();
    // println!("we start at {}", i3);

    this.at_statement_start = true;
    expression(this, mc, f, it, false)?;
    this.at_statement_start = false;

    // Mark that the last statement was an expression for implicit returns.
    // Assignments and `x := …` come through here too, but aren't expressions.
    // A statement that leaves nothing to pop (an assignment, `local x`) has no
    // value to return either.
    let nothing_left = this.flip_override_pop();
    this.last_was_expression = !std::mem::take(&mut this.not_an_expression) && !nothing_left;

    if !nothing_left {
        // For implicit returns, we might want to keep the value(s) on the stack
        // if this is the last statement in a function, but we can't know that here
        // The function compilation will handle this by checking last_was_expression

        // If we have multiple expressions and implicit returns are enabled,
        // we might want to keep them all on the stack for the function to return
        if this.language_flags.implicit_returns && this.get_expression_count() > 1 {
            // Don't pop - keep all values for potential multiple return
        } else {
            // Pop the single expression value as usual
            this.emit_at(f, OpCode::POP);
        }
    }

    this.local_declare_mode = false;
    devnote!(this it "expression_statement end");
    Ok(())
}

fn function_expression<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    _can_assign: bool,
) -> Catch {
    devnote!(this it "function_expression");
    // current_location was set to the `function` keyword's position by the
    // parse_precedence store() call that dispatched us here.
    let start_line = this.current_location.0;
    // build_function(this, mc, f, it, ident_clone, global_ident, false)?;
    build_function(this, mc, f, it, "".to_owned(), false, false, start_line)
}

/// Compile an arrow function `params -> body`. `params` are the parameter names
/// already collected by the caller; the `->` is the current peek and is consumed
/// here. The body is either a single expression or a `do … end` block, and is
/// ALWAYS implicitly returned (regardless of the `implicit-return` flag). Emits a
/// `CLOSURE` (+ upvalue registrations) into the enclosing function `f`.
#[cfg(feature = "arrow")]
fn build_arrow_function<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    params: Vec<Binder>,
    start_line: usize,
) -> Catch {
    devnote!(this it "build_arrow_function");
    expect_token!(this it ArrowFunction); // '->'
    let mut f2 = FunctionObject::new(Some("".to_owned()), false);
    f2.start_line = start_line;
    f2.source_index = this.current_source_index;
    f2.chunk_name = this.current_chunk_name.clone();
    let fr2 = &mut f2;
    let saved_assign = this.save_assignment_state();
    begin_scope(this);
    begin_functional_scope(this);
    let arity = params.len() as u8;
    let mut patterns = Vec::new();
    for p in params {
        match p {
            Binder::Name(p) => {
                add_local(this, p)?;
            }
            Binder::Pattern(p) => patterns.push((destructure::add_pattern_slot(this)?, p)),
        }
    }
    fr2.arity = arity;
    // A normal function body opens with a POP of the (parser-absorbed) closing
    // `)` token, which the VM's call convention relies on for frame alignment.
    // An arrow has no `)` to absorb, so emit the equivalent leading POP here.
    this.emit_at(fr2, OpCode::POP);
    for (src, p) in patterns {
        destructure::declare_from(this, mc, fr2, src, p)?;
    }

    if let Token::Do = this.peek(it)? {
        // multi-statement body: `do … end`, last expression implicitly returned
        this.eat(it); // 'do'
        block(this, mc, fr2, it)?; // parses statements until `end`, eats `end`
        fr2.end_line = this.last_end_line;
        if let &OpCode::RETURN(_) | &OpCode::RETURN_OPEN(_) = fr2.chunk.code.last().unwrap() {
            // an explicit `return` already closed the body
        } else {
            this.drop_last_if(fr2, &OpCode::POP);
            // arrows always implicit-return the last expression
            if !this.last_was_expression {
                this.emit_at(fr2, OpCode::NIL);
            }
            this.emit_at(fr2, OpCode::RETURN(this.get_expression_count()));
            this.set_expression_count(0);
        }
    } else {
        // single-expression body, implicitly returned. Use expression_single so a
        // following comma ends the arrow (e.g. in `f(x -> x*10, 5)` the `, 5` is
        // f's next argument, not part of the arrow body). Multi-value returns need
        // a `do … end` body.
        this.set_expression_count(1);
        expression_single(this, mc, fr2, it, false)?;
        this.emit_at(fr2, OpCode::RETURN(this.get_expression_count()));
        this.set_expression_count(0);
    }

    end_scope(this, fr2, true);
    let state = end_functional_scope(this);
    this.restore_assignment_state(saved_assign);
    f2.upvalue_count = state.up_values.len() as u8;
    f2.is_variadic = state.vararg > 0;
    f2.varidic_index = if state.vararg > 0 { state.vararg - 1 } else { 0 };

    let func_value = Value::Function(Gc::new(mc, f2));
    let constant = this.write_constant(f, func_value);
    this.emit_at(f, OpCode::CLOSURE { constant });
    for val in state.up_values.iter() {
        this.emit_at(
            f,
            OpCode::REGISTER_UPVALUE {
                index: val.ident,
                neighboring: val.neighboring,
            },
        );
    }
    Ok(())
}

fn variable<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    can_assign: bool,
) -> Catch {
    devnote!(this it "variable");
    // Single-param arrow `x -> body`: the receiver ident is followed by `->`.
    #[cfg(feature = "arrow")]
    if this.language_flags.arrow_functions && matches!(this.peek(it)?, Token::ArrowFunction) {
        if let Token::Identifier(name) = this.copy_store()? {
            let line = this.current_location.0;
            return build_arrow_function(this, mc, f, it, vec![Binder::Name(name)], line);
        }
    }
    // let t = this.previous.clone();
    // let ident = if let Token::Identifier(ident) = t.0 {
    //     this.identifer_constant(ident)
    // } else {
    //     unreachable!()
    // };
    // if let Some(Ok((Token::Assign, _))) = this.peek() {
    //     this.advance();
    //     next_expression(this);
    //     this.emit(OpCode::DEFINE_GLOBAL { constant: ident }, t.1);
    // } else {
    //     this.emit(OpCode::LITERAL { dest: ident, literal: ident }, t.1);
    // }
    match this.peek(it)? {
        Token::StringLiteral(_) => call_string(this, mc, f, it, can_assign),
        Token::OpenBrace => call_table(this, mc, f, it, can_assign),
        _ => named_variable(this, mc, f, it, can_assign),
    }
}

/// This is the second concept of vararg, the usage of, not the param.
fn vararg_variable(
    this: &mut Compiler,
    _mc: &Mutation,
    f: FnRef,
    it: &mut Peekable<Lexer>,
    can_assign: bool,
) -> Catch {
    devout!("{}", "we hit here".green());
    devnote!(this it "vararg_variable");

    if can_assign {
        if let Token::Assign = this.peek(it)? {
            devout!("{}", "we error".red());
            return Err(this.error_at(SiltError::InvalidVarArgAssignment));
        }
    }

    // let mut found_vararg = false;
    // for local in this.locals.iter().rev() {
    //     if let Some(ref ident) = local.ident {
    //         if ident == "..." {
    //             found_vararg = true;
    //             break;
    //         }
    //     }
    //     // Stop searching if we hit a different functional depth
    //     if local.functional_depth < this.functional_depth {
    //         break;
    //     }
    // }
    let vararg = this.get_vararg();

    if this.functional_depth > 0 && vararg == 0 {
        devout!("{} {}", "we error".on_red(), vararg);
        return Err(this.error_at(SiltError::InvalidVarArgUsage));
    }

    // let _index = if vararg > 0 { vararg - 1 } else { 0 };
    let count = this.expected_multi;
    let is_arg = this.is_arg_mode();
    if is_arg {
        this.set_trailing_vararg(true);
    }

    // No local placeholder here: whatever VARARG pushes is consumed by the
    // enclosing operation (the declared locals, setters, CALL, TABLE_BUILD,
    // RETURN). Reserving a slot made every local declared after any `...` use
    // in the function read the wrong stack slot.
    this.emit_at(f, OpCode::VARARG { is_arg, count });

    Ok(())
}

/// Scan ahead (on a copy of the token stream, positioned just after a statement's
/// leading name) for `name{.f|[k]} , name{.f|[k]} … =`: an assignment with two or more
/// targets, at least one of them a field or index. Anything else at bracket depth 0
/// (an operator, a call, a keyword) means this is not such an assignment.
fn is_field_multi_assign(it: &Peekable<Lexer>) -> bool {
    let mut ahead = it.clone();
    let mut next = move || loop {
        match ahead.next() {
            Some(Ok((Token::Comment, _))) => continue,
            Some(Ok((t, _))) => return Some(t),
            _ => return None,
        }
    };
    let (mut targets, mut indexed) = (1, false);
    loop {
        match next() {
            Some(Token::Dot) => {
                if !matches!(next(), Some(Token::Identifier(_))) {
                    return false;
                }
                indexed = true;
            }
            Some(Token::OpenBracket) => {
                let mut depth = 1;
                while depth > 0 {
                    match next() {
                        Some(Token::OpenBracket | Token::OpenParen | Token::OpenBrace) => depth += 1,
                        Some(Token::CloseBracket | Token::CloseParen | Token::CloseBrace) => {
                            depth -= 1
                        }
                        Some(_) => {}
                        None => return false,
                    }
                }
                indexed = true;
            }
            Some(Token::Comma) => {
                if !matches!(next(), Some(Token::Identifier(_))) {
                    return false;
                }
                targets += 1;
            }
            Some(Token::Assign) => return indexed && targets > 1,
            _ => return false,
        }
    }
}

/// Compile a multiple assignment that has field/index targets (see
/// `is_field_multi_assign`); `first` is the already-consumed leading name. Lua order:
/// every target's receiver and keys are evaluated left to right, then every value, and
/// only then are the assignments made, left to right. The stack is
/// `[recv, keys…]* v1 … vn`, held as hidden locals while each target copies its
/// operands back up and runs an ordinary setter; a final `POPS` drops them all.
fn field_multi_assign<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    first: String,
) -> Catch {
    /// A plain variable's setter, or a field with this many keys on the stack.
    enum Target {
        Var(OpCode),
        Field(u8),
    }
    let mut targets: Vec<Target> = Vec::new();
    this.set_can_multivar_set(false);
    let mut ident = first;
    loop {
        let ops = resolve_etters(this, mc, f, it, ident);
        if matches!(this.peek(it)?, Token::Dot | Token::OpenBracket) {
            this.emit_at(f, ops.1);
            let count = table_indexer(this, mc, f, it)?;
            targets.push(Target::Field(count as u8));
        } else {
            targets.push(Target::Var(ops.0));
        }
        if !matches!(this.peek(it)?, Token::Comma) {
            break;
        }
        this.eat(it);
        let (res, loc) = this.pop(it);
        this.current_location = loc;
        ident = match res? {
            Token::Identifier(i) => i,
            other => return Err(this.error_at(SiltError::InvalidAssignment(other))),
        };
    }
    match this.peek(it)? {
        Token::Assign => this.eat(it),
        other => {
            let other = other.clone();
            return Err(this.error_at(SiltError::InvalidAssignment(other)));
        }
    }

    // The values: adjusted to one per target exactly as the plain-name path does.
    let need = targets.len() as isize;
    this.expected_multi = need as u8;
    this.set_expression_count(1);
    this.override_pop();
    expression(this, mc, f, it, false)?;
    this.set_can_multivar_set(true);
    let remainder = need - this.get_expression_count() as isize;
    match remainder.cmp(&0) {
        Ordering::Greater => match f.chunk.read_last_code() {
            OpCode::CALL(u, _, v) => {
                f.chunk.patch_last(OpCode::CALL(*u, (remainder + 1) as u8, *v));
            }
            OpCode::VARARG { .. } => {}
            _ => this.emit_at(f, OpCode::NILS(remainder as u8)),
        },
        Ordering::Less => this.emit_at(f, OpCode::POPS((-remainder) as u8)),
        Ordering::Equal => {}
    }

    // The stack now holds every target's receiver and keys, then one value per
    // target, all above this statement's locals. Name them as hidden locals so each
    // target can copy its receiver, keys and value back to the top with GET_LOCAL
    // and run an ordinary setter; then drop them all. (No opcode of its own: every
    // new opcode costs the whole dispatch loop a little.)
    let held: usize = targets
        .iter()
        .map(|t| match t {
            Target::Var(_) => 0,
            Target::Field(depth) => *depth as usize + 1,
        })
        .sum::<usize>()
        + targets.len();
    let first = this.locals.len();
    for _ in 0..held {
        add_local_placeholder(this)?;
    }
    // each hidden slot has the type of what was pushed into it, so a typed field
    // checks its value as in a single assignment
    #[cfg(feature = "typing")]
    {
        let types = this.tc_top_n(held);
        for (l, ty) in this.locals[first..].iter_mut().zip(types) {
            l.ty = ty;
        }
    }
    let mut operand = first;
    let mut value = first + held - targets.len();
    for target in targets.iter() {
        match target {
            Target::Var(setter) => {
                let slot = slot_of_local(this, value);
                this.emit_at(f, OpCode::GET_LOCAL { index: slot });
                this.emit_at(f, setter.clone());
            }
            Target::Field(depth) => {
                for k in 0..=*depth as usize {
                    let slot = slot_of_local(this, operand + k);
                    this.emit_at(f, OpCode::GET_LOCAL { index: slot });
                }
                operand += *depth as usize + 1;
                let slot = slot_of_local(this, value);
                this.emit_at(f, OpCode::GET_LOCAL { index: slot });
                this.emit_at(f, OpCode::TABLE_SET { depth: *depth });
            }
        }
        value += 1;
    }
    for _ in 0..held {
        this.locals.pop();
        this.local_count -= 1;
    }
    this.emit_at(f, OpCode::POPS(held as u8));
    Ok(())
}

/// The stack slot of `locals[i]`, relative to the current function's frame.
fn slot_of_local(this: &Compiler, i: usize) -> u8 {
    let offset = if this.functional_depth > 0 {
        this.local_functional_offset[this.functional_depth - 1]
    } else {
        0
    };
    (i - offset) as u8
}

fn resolve_etters<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    ident: String,
) -> (OpCode, OpCode) {
    // TODO currently this mechanism searches the entire local stack to determine local and then up values,  ideally we check up values first once we raise out of the functional scope instead of continuing to walk the local stack, but this will work for now.
    match resolve_local(this, it, &ident) {
        Some((i, is_up)) => {
            if is_up {
                (
                    OpCode::SET_UPVALUE { index: i },
                    OpCode::GET_UPVALUE { index: i },
                )
            } else {
                (
                    OpCode::SET_LOCAL { index: i },
                    OpCode::GET_LOCAL { index: i },
                )
            }
        }
        None => {
            // println!("============== we're in {}", ident);
            let ident = this.identifer_constant(mc, f, ident);
            // add_upvalue(this, ident, this.scope_depth);
            (
                OpCode::SET_GLOBAL { constant: ident },
                OpCode::GET_GLOBAL { constant: ident },
            )
        }
    }
}

fn print_var_stack(_v: &[Option<(OpCode, OpCode)>]) {
    #[cfg(feature = "dev-out")]
    {
        println!(":::::::::::::::::::::::::::::::::::::");
        print!("var stack -> ");
        for o in _v.iter() {
            if let Some(v) = o {
                print!("({},{})", v.0, v.1)
            } else {
                print!("( -, - )")
            }
        }
        println!();
        println!(":::::::::::::::::::::::::::::::::::::");
    }
}

/// Parse a `: Type` annotation (typing Phase 1). Assumes the upcoming token is
/// `:`; consumes it and a single type name, returning the parsed `Type`. Union,
/// optional (`T?`), function, and table-shape syntax are deferred to later
/// phases. Compile-time only — nothing is emitted.
/// Parse a `: Type` annotation. Assumes the upcoming token is `:`; consumes
/// it and a full type expression (`T?`, `A | B`, `{x: T}`, `{T}`, `(T) -> R`,
/// aliases). Compile-time only — nothing is emitted.
#[cfg(feature = "typing")]
fn parse_type_annotation(
    this: &mut Compiler,
    it: &mut Peekable<Lexer>,
) -> Result<crate::types::Type, ErrorTuple> {
    devnote!(this it "parse_type_annotation");
    this.eat(it); // ':'
    this.parse_type(it)
}

/// Record a declaration's `: T` annotation: on the newest local, or for a
/// `global` declaration in the script's global types.
#[cfg(feature = "typing")]
fn annotate(this: &mut Compiler, name: String, ty: crate::types::Type) {
    if this.local_declare_mode {
        if let Some(local) = this.locals.last_mut() {
            local.ty = ty;
        }
    } else {
        this.tc.script_globals.insert(name, ty);
    }
}

/// Map a compound-assignment token to the binary opcode it applies.
/// `x += e` desugars to `x = x <op> e`.
#[cfg(feature = "compound-assignment")]
fn compound_op(token: &Token) -> Option<OpCode> {
    Some(match token {
        Token::AddAssign => OpCode::ADD,
        Token::SubAssign => OpCode::SUB,
        Token::MultiplyAssign => OpCode::MULTIPLY,
        Token::DivideAssign => OpCode::DIVIDE,
        Token::ModulusAssign => OpCode::MODULUS,
        Token::PowerAssign => OpCode::POWER,
        Token::FloorDivideAssign => OpCode::FLOOR_DIVIDE,
        Token::ConcatAssign => OpCode::CONCAT,
        _ => return None,
    })
}

/// `x <op>= e` for a simple variable (local / upvalue / global). The variable's
/// (setter, getter) pair was just gathered onto `var_stack`. We emit the getter
/// to push the current value, evaluate the RHS, apply `op`, then store back.
#[cfg(feature = "compound-assignment")]
fn compound_assign_var<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    op: OpCode,
) -> Catch {
    devnote!(this it "compound_assign_var");
    // Compound assignment never has multiple targets (`a, b += 1` is invalid).
    let pair = match this.var_stack.len() {
        1 => this.var_stack.pop().flatten(),
        _ => None,
    };
    let (setter, getter) = match pair {
        Some(p) => p,
        None => {
            let tok = this.peek(it)?.clone();
            return Err(this.error_at(SiltError::InvalidAssignment(tok)));
        }
    };
    this.eat(it); // the compound operator
    this.emit_at(f, getter); // current value of the target
    this.set_can_multivar_set(false);
    expression_single(this, mc, f, it, false)?; // right-hand side
    this.set_can_multivar_set(true);
    this.emit_at(f, op); // current <op> rhs
    this.emit_at(f, setter); // store result (the setter consumes the value)
    this.override_pop(); // assignment is a statement; suppress the expression-statement pop
    Ok(())
}

fn named_variable<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    can_assign: bool,
) -> Catch {
    devnote!(this it "-> named_variables");
    let at_start = std::mem::take(&mut this.at_statement_start);
    let t = this.copy_store()?;

    // ident getter/setter gather for 1 variable, then continue on our while loop to check for
    // more. This should usually only hit for multi var assignment

    // `type Name = T` — a type alias statement (Luau). Emits nothing.
    #[cfg(feature = "typing")]
    if let Token::Identifier(s) = &t {
        if s == "type" && matches!(this.peek(it)?, Token::Identifier(_)) {
            let (nres, _) = this.pop(it);
            let name = match nres? {
                Token::Identifier(n) => n,
                _ => unreachable!(),
            };
            expect_token!(this it Assign);
            let ty = this.parse_type(it)?;
            this.tc.aliases.insert(name, ty);
            this.override_pop();
            return Ok(());
        }
    }

    // `t.x, t.y = …` / `a, t[i] = …`: a target list with a field or index in it. The
    // comma walk below only understands plain names, so these get their own path.
    if can_assign
        && this.can_multivar_set
        && !this.local_declare_mode
        && !this.global_declare_mode
        && matches!(this.peek(it)?, Token::Dot | Token::OpenBracket | Token::Comma)
        && is_field_multi_assign(it)
    {
        return match t {
            Token::Identifier(ident) => field_multi_assign(this, mc, f, it, ident),
            _ => unreachable!(),
        };
    }

    #[cfg(feature = "typing")]
    let name = if let Token::Identifier(ident) = &t { ident.clone() } else { String::new() };
    // the names gathered, in case `:=` turns them into a declaration
    let mut names: Vec<String> = Vec::new();
    let ops = if let Token::Identifier(ident) = t {
        // devout!("assigning to identifier: {}", ident);
        // only `a :=` or `a, b :=` need the names (most statements are `a = …`
        // or a read, and copying every name showed in compile times)
        if at_start && matches!(this.peek(it)?, Token::Op(Operator::ColonEquals) | Token::Comma) {
            names.push(ident.clone());
        }
        if this.local_declare_mode {
            declare_pending_local(this, ident)?
        } else {
            resolve_etters(this, mc, f, it, ident)
        }
    } else {
        unreachable!()
    };

    // Typed local declaration `local x: T = …` — intercept the annotation before
    // the colon reaches the method-call path. Compile-time only.
    #[cfg(feature = "typing")]
    if (this.local_declare_mode || this.global_declare_mode)
        && matches!(this.peek(it)?, Token::Colon)
    {
        let ty = parse_type_annotation(this, it)?;
        annotate(this, name, ty);
    }

    // println!("and then it's {} {}", ops.0, this.can_multivar_set);
    this.var_stack.push(if !this.local_declare_mode {
        Some(ops)
    } else {
        None
    });
    if this.can_multivar_set {
        // These commas are intended for multivar setting aka what to assign to. x,y= ...
        // Check for additional variables in multi-variable context
        while let Token::Comma = this.peek(it)? {
            devnote!(this it "-> multi_var comma walk");
            add!(this);
            this.eat(it);
            if let Token::Identifier(_) = this.peek(it)? {
                let t = this.pop(it);
                this.current_location = t.1;

                let t = t.0?;
                #[cfg(feature = "typing")]
                let name = if let Token::Identifier(ident) = &t { ident.clone() } else { String::new() };
                let ops = if let Token::Identifier(ident) = t {
                    if at_start {
                        names.push(ident.clone());
                    }
                    if this.local_declare_mode {
                        declare_pending_local(this, ident)?
                    } else {
                        resolve_etters(this, mc, f, it, ident)
                    }
                } else {
                    unreachable!()
                };
                // typed multi-var: `local a: T, b: U = …`
                #[cfg(feature = "typing")]
                if (this.local_declare_mode || this.global_declare_mode)
                    && matches!(this.peek(it)?, Token::Colon)
                {
                    let ty = parse_type_annotation(this, it)?;
                    annotate(this, name, ty);
                }
                this.var_stack.push(if !this.local_declare_mode {
                    Some(ops)
                } else {
                    None
                });
            } else {
                // We encountered a non-identifier after comma
                // This means we have a mixed expression like "a, 5" or "a, func()"
                // For assignment, this is invalid. For retrieval, we need to handle it differently.
                let t = this.peek(it)?;

                if can_assign && matches!(t, Token::Assign) {
                    // This would be invalid assignment like "a, 5 = ..."
                    return Err(this.error_at(SiltError::InvalidAssignment(t.clone())));
                }
                // we at least know multivar setting has ended
                this.set_can_multivar_set(false);

                // For retrieval context, we need to drain the getters we've collected so far
                // and then continue parsing as a regular expression
                // this.return_count = this.var_stack.len() as u8;
                this.drain_getters(f);

                // Now parse the remaining expression starting from current position
                // We need to handle this as part of a larger comma-separated expression
                // this.return_count += 1;
                this.parse_precedence(mc, f, it, Precedence::Assignment, false)?;

                return Ok(());
            }
        }
        print_var_stack(&this.var_stack);
    }
    // loop {
    //     //normal assigment
    //
    //     devout!("setter: {}, getter: {}", setter, getter);
    //
    //     if let  {
    //     } else {
    //         break;
    //     }
    // }
    //

    /*
     * normally:
     * expression for value
     * set_var id
     *
     * with table:
     * push table ref onto stack
     * expression for index OR constant for index
     * repeat for each chained index and remember count
     * expression for value
     * set_table with depth = index count
     *
     *
     */
    // `a, b := …` (Go's short declaration) declares new locals, exactly as
    // `local a, b = …` would. The names were gathered as assignment targets, so
    // trade them for pending locals; they come into scope after the statement.
    let short_declare = matches!(this.peek(it)?, Token::Op(Operator::ColonEquals));
    let assigning = short_declare || matches!(this.peek(it)?, Token::Assign);
    let pending_mark = this.pending_locals.len();
    if short_declare {
        if !at_start || this.local_declare_mode || this.var_stack.len() != names.len() {
            let tok = this.peek(it)?.clone();
            return Err(this.error_at(if at_start {
                SiltError::InvalidAssignment(tok)
            } else {
                SiltError::ShortDeclareNotStatement
            }));
        }
        this.var_stack.clear();
        for n in names {
            declare_pending_local(this, n)?;
            this.var_stack.push(None);
        }
        this.local_declare_mode = true;
    }
    let r = assign_or_get(this, mc, f, it, can_assign);
    if short_declare {
        name_pending_locals(this, pending_mark);
    }
    if assigning {
        this.not_an_expression = true;
    }
    r
}

/// The rest of `named_variable`: the targets are on `var_stack`; assign to them
/// (`=` or `:=`), or read them.
fn assign_or_get<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    can_assign: bool,
) -> Catch {
    // `[a, b] = t` on the next line starts a new statement: just read
    if destructure::bracket_pattern_ahead(this, it) {
        this.drain_getters(f);
        return Ok(());
    }
    match this.peek(it)? {
        Token::Assign | Token::Op(Operator::ColonEquals) => {
            if can_assign {
            #[allow(unused_variables)]
            let declaring = this.local_declare_mode;
            // TODO is this the best fix for local passing?
            this.local_declare_mode=false;
            this.global_declare_mode = false;
                this.eat(it);
                let assign_need = this.var_stack.len() as isize;
                this.expected_multi = assign_need as u8;
                this.set_expression_count(1);
                // if assign_need > 1 {
                //     this.emit_at(f, OpCode::NEED(assign_need as u8));
                // }
                // println!("=============== pre setters {}", this.peek(it)?);
                std::mem::swap(&mut this.var_stack, &mut this.var_set_stack);
                // println!("set stack is {}", this.var_set_stack.len());
                this.override_pop();
                this.set_can_multivar_set(false);
                expression(this, mc, f, it, false)?;
                this.set_can_multivar_set(true);
                // println!("=============== setters? {}", this.var_stack.len());
                print_var_stack(&this.var_set_stack);
                print_var_stack(&this.var_stack);
                // println!(
                //     "{} {} <-> exp# {}",
                //     "==================check here need".yellow(),
                //     assign_need,
                //     this.expression_count
                // );

                // a,b,c,d,e = 1, fn(), fn()
                // 5 = 1, 2 , 3..
                let remainder = assign_need - this.get_expression_count() as isize;
                match remainder.cmp(&0) {
                    Ordering::Greater => {
                        // we have room so spread the last if possible
                        // let offset = this.current_index - 1;
                        match f.chunk.read_last_code() {
                            OpCode::CALL(u, _, v) if !this.grouped => {
                                // the remainder is how much MORE we would need, at least 1 is
                                // already assumed so we add 1+remainder. Preserve the variadic
                                // flag already resolved by call()/arguments().
                                // devout!("{} {}", "modify call to ".red(), remainder + 1);
                                f.chunk.patch_last(OpCode::CALL(*u, (remainder + 1) as u8, *v));
                                #[cfg(feature = "typing")]
                                this.tc_spread_last_call((remainder + 1) as usize);
                            }
                            // we have exception for vararg because they set their own stack lengths and dont need nil padding
                            OpCode::VARARG {
                                is_arg: _,
                                count: _,
                            } => {}
                            _ => this.emit_at(f, OpCode::NILS(remainder as u8)),
                        }
                    }
                    Ordering::Less => {
                        // pop extra
                        this.emit_at(f, OpCode::POPS((-remainder) as u8));
                    }
                    Ordering::Equal => {}
                }
                // for _ in 0..remainder {
                //     this.emit_at(f, OpCode::NIL);
                // }

                // `local a: T, b = …`: the values now on the stack become the new
                // locals — check annotations / infer (strict) before draining.
                #[cfg(feature = "typing")]
                if declaring {
                    this.tc_declare_locals(assign_need as usize, this.current_location);
                }
                // println!("multivar drain 2");
                this.drain_setters(f);
            } else {
                // this.return_count = this.var_stack.len() as u8;
                this.drain_getters(f);
            }
        }
        #[cfg(feature = "compound-assignment")]
        ct @ (Token::AddAssign
        | Token::SubAssign
        | Token::MultiplyAssign
        | Token::DivideAssign
        | Token::ModulusAssign
        | Token::PowerAssign
        | Token::FloorDivideAssign
        | Token::ConcatAssign) => {
            // `x <op>= e` on a simple variable.
            if !can_assign || !this.language_flags.compound_assignment {
                let tok = ct.clone();
                return Err(this.error_at(SiltError::InvalidAssignment(tok)));
            }
            let op = compound_op(ct).unwrap();
            compound_assign_var(this, mc, f, it, op)?;
        }
        Token::OpenBracket | Token::Dot => {
            // println!("drain 4");
            this.drain_getters(f); // TODO we should probably error if this is higher then 1
            let count = table_indexer(this, mc, f, it)? as u8;
            match this.peek(it)? {
                Token::Assign => {
                    this.eat(it);
                    // The value is an expression, not more assignment targets: without
                    // this, a local followed by a comma inside it (`t.f = { k, 1, k }`,
                    // `t[#t + 1] = { v, 2 }`) starts a multivar comma-walk and the
                    // constructor is mis-compiled (SILT-BUGS #5, #15). The plain-variable
                    // assignment path does the same.
                    let prev_multivar = this.can_multivar_set;
                    this.set_can_multivar_set(false);
                    expression(this, mc, f, it, false)?;
                    this.set_can_multivar_set(prev_multivar);
                    this.emit_at(f, OpCode::TABLE_SET { depth: count });
                    // override statement end pop because instruction takes care of it
                    this.override_pop();
                }
                #[cfg(feature = "compound-assignment")]
                ct @ (Token::AddAssign
                | Token::SubAssign
                | Token::MultiplyAssign
                | Token::DivideAssign
                | Token::ModulusAssign
                | Token::PowerAssign
                | Token::FloorDivideAssign
                | Token::ConcatAssign) => {
                    // `t.f <op>= e` / `t[k] <op>= e`. Duplicate the receiver+keys
                    // (DUP_N) so the same operands feed a TABLE_GET (read current)
                    // and a TABLE_SET (store result) — no re-evaluation of `t`/`k`.
                    if !can_assign || !this.language_flags.compound_assignment {
                        let tok = ct.clone();
                        return Err(this.error_at(SiltError::InvalidAssignment(tok)));
                    }
                    let op = compound_op(ct).unwrap();
                    this.eat(it);
                    this.emit_at(f, OpCode::DUP_N(count + 1));
                    this.emit_at(f, OpCode::TABLE_GET { depth: count });
                    this.set_can_multivar_set(false);
                    expression_single(this, mc, f, it, false)?;
                    this.set_can_multivar_set(true);
                    this.emit_at(f, op);
                    this.emit_at(f, OpCode::TABLE_SET { depth: count });
                    this.override_pop();
                }
                Token::Colon => {
                    // method call on a chained receiver, e.g. `a.b:m()`. Resolve
                    // the chain to leave the receiver on the stack, then METHOD_GET.
                    emit_chain_read(this, f, count);
                    emit_method_get(this, mc, f, it)?;
                }
                _ => {
                    emit_chain_read(this, f, count);
                    // add!(this);
                }
            }
        }
        Token::Colon => {
            // method call on a bare variable receiver, e.g. `t:m()`.
            this.drain_getters(f);
            emit_method_get(this, mc, f, it)?;
        }
        _ => {
            if this.local_declare_mode {
                // Bare local declaration with no initializer (`local x`, `local a, b, c`).
                // Each declared name reserved a slot but pushed no value; occupy them with
                // nil so subsequent locals land in the right slots. Without this the slot
                // is left uninitialized and everything after it is misaligned (and a later
                // closure capture could underflow `i - offset` in `resolve_local`).
                let n = this.var_stack.len();
                this.drain_getters(f); // clears the (None) var_stack entries
                this.local_declare_mode = false;
                match n {
                    0 => {}
                    1 => this.emit_at(f, OpCode::NIL),
                    _ => this.emit_at(f, OpCode::NILS(n as u8)),
                }
                // The pushed nil(s) ARE the locals' slots — don't let the statement pop them.
                this.override_pop();
            } else {
                // this.return_count = this.var_stack.len() as u8;
                this.drain_getters(f);
            }
        }
    }

    // if can_assign
    //     && if let Token::Assign = this.peek()? {
    //         true
    //     } else {
    //         false
    //     }
    // {
    //     this.eat();
    //     expression(this, false)?;
    //     this.emit_at(setter);
    // } else {
    //     this.emit_at(getter);
    // }

    // if let &Token::Assign = this.get_current()? {
    //     let loc = this.current_location;
    //     expression(this, false)?;
    //     this.emit(OpCode::DEFINE_GLOBAL { constant: ident }, loc);
    // } else {
    //     this.emit_at(OpCode::GET_GLOBAL { constant: ident });
    // }
    Ok(())
}

fn grouping<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    _can_assign: bool,
) -> Catch {
    devnote!(this it "-> grouping");
    let start = this.current_location;
    // A `(` that opens with an identifier may be an arrow parameter list
    // (`(a, b) -> …`, `(a) -> …`) rather than a grouped expression. Disambiguate
    // there; everything else is an ordinary grouping.
    #[cfg(feature = "arrow")]
    if this.language_flags.arrow_functions {
        // `({x, y}) -> …` and `({1, 2})` look alike until the `->`
        let pattern_params = matches!(this.peek(it)?, Token::OpenBrace | Token::OpenBracket)
            && destructure::paren_is_arrow_params(it);
        match this.peek(it)? {
            // `()` is only valid as a zero-parameter arrow `() -> body`
            Token::CloseParen => {
                this.eat(it); // ')'
                return build_arrow_function(this, mc, f, it, vec![], start.0);
            }
            Token::Identifier(_) => return grouping_or_arrow(this, mc, f, it, start),
            Token::OpenBrace | Token::OpenBracket if pattern_params => {
                let mut params = Vec::new();
                loop {
                    if matches!(this.peek(it)?, Token::OpenBrace | Token::OpenBracket) {
                        params.push(Binder::Pattern(destructure::parse_pattern(this, it)?));
                    } else {
                        match this.pop(it).0? {
                            Token::Identifier(n) => params.push(Binder::Name(n)),
                            other => {
                                return Err(this.error_at(SiltError::InvalidTokenPlacement(other)))
                            }
                        }
                    }
                    // parameter types are parsed and dropped, as for named arrow params
                    #[cfg(feature = "typing")]
                    if matches!(this.peek(it)?, Token::Colon) {
                        let _ = parse_type_annotation(this, it)?;
                    }
                    if matches!(this.peek(it)?, Token::Comma) {
                        this.eat(it);
                    } else {
                        break;
                    }
                }
                expect_token!(this it CloseParen);
                return build_arrow_function(this, mc, f, it, params, start.0);
            }
            _ => {}
        }
    }
    expression(this, mc, f, it, false)?;
    // Consume the closing `)`. Without this the `)` is left at the cursor; since
    // it has no infix rule the enclosing precedence loop halts and any operator
    // after the group (e.g. the `* 3` in `(1+2)*3`) is silently dropped.
    expect_token!(
        this,
        it,
        CloseParen,
        this.error_at(SiltError::UnterminatedParenthesis(start.0, start.1))
    );
    close_group(this, f);
    Ok(())
}

/// A `)` just closed a parenthesized expression: it is one value, so a call or
/// `...` inside must not spread into the surrounding list.
fn close_group(this: &mut Compiler, f: FnRef) {
    truncate_trailing_vararg(this, f);
    this.grouped = true;
}

/// Entered from `grouping` when a `(` is immediately followed by an identifier.
/// Resolves the ambiguity between an arrow parameter list and an ordinary
/// parenthesized expression:
///   `(a, b) -> …` / `(a) -> …`            → arrow function
///   `(a: number, b: number) -> …`         → typed arrow params (with `typing`)
///   `(a)`                                 → grouped variable
///   `(a + b)` / `(x -> …)`                → ordinary grouped expression
#[cfg(feature = "arrow")]
fn grouping_or_arrow<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    start: TokenCell,
) -> Catch {
    this.store(it); // current = first ident (consumed)
    let first = match this.copy_store()? {
        Token::Identifier(n) => n,
        _ => unreachable!("grouping_or_arrow entered on a non-identifier"),
    };
    // Decide whether this is an arrow parameter list. A `,` unambiguously means
    // one. A `:` (typed first param, `typing` feature) needs disambiguation:
    // `(a: T, …)` is a typed param list, but `(a:method(…))` is a parenthesized
    // method call — decided by the token after the name (`(` ⇒ method call).
    let mut in_param_list = false;
    #[cfg(feature = "typing")]
    if matches!(this.peek(it)?, Token::Colon) {
        this.eat(it); // ':'
        let (nres, _) = this.pop(it);
        let name = match nres? {
            Token::Identifier(n) => n,
            Token::Nil => "nil".to_string(),
            Token::Function => "function".to_string(),
            other => return Err(this.error_at(SiltError::InvalidTokenPlacement(other))),
        };
        if matches!(this.peek(it)?, Token::OpenParen) {
            // `(a:method(…))` — a grouped method call, not a typed param list.
            return finish_grouped_method_call(this, mc, f, it, first, name, start);
        }
        // `name` annotated `first`; this is a typed parameter list
        in_param_list = true;
    }
    if !in_param_list {
        in_param_list = matches!(this.peek(it)?, Token::Comma);
    }
    if in_param_list {
        let mut params = vec![Binder::Name(first)];
        while matches!(this.peek(it)?, Token::Comma) {
            this.eat(it); // ','
            if matches!(this.peek(it)?, Token::OpenBrace | Token::OpenBracket) {
                params.push(Binder::Pattern(destructure::parse_pattern(this, it)?));
                continue;
            }
            let (res, _) = this.pop(it);
            match res? {
                Token::Identifier(n) => params.push(Binder::Name(n)),
                other => return Err(this.error_at(SiltError::InvalidTokenPlacement(other))),
            }
            // optional type annotation on each subsequent param (parsed and
            // consumed; recording it on the param local is a follow-up)
            #[cfg(feature = "typing")]
            if matches!(this.peek(it)?, Token::Colon) {
                let _ = parse_type_annotation(this, it)?;
            }
        }
        expect_token!(this it CloseParen);
        return build_arrow_function(this, mc, f, it, params, start.0);
    }
    match this.peek(it)? {
        Token::CloseParen => {
            this.eat(it); // ')'
            if matches!(this.peek(it)?, Token::ArrowFunction) {
                // `(a) -> …` — single parenthesized parameter
                build_arrow_function(this, mc, f, it, vec![Binder::Name(first)], start.0)
            } else {
                // `(a)` — ordinary parenthesized variable; emit its getter
                let (_set, getter) = resolve_etters(this, mc, f, it, first);
                this.emit_at(f, getter);
                Ok(())
            }
        }
        _ => {
            // ordinary grouped expression starting with an identifier, e.g.
            // `(a + b)` or `(x -> x + 1)`. Resume parsing from the stored ident.
            this.parse_precedence(mc, f, it, Precedence::Assignment, true)?;
            expect_token!(
                this,
                it,
                CloseParen,
                this.error_at(SiltError::UnterminatedParenthesis(start.0, start.1))
            );
            close_group(this, f);
            Ok(())
        }
    }
}

/// Recover a parenthesized method call `(receiver:method(args))` that the typed
/// arrow-param lookahead initially mistook for `(a: Type)`. The `receiver`, the
/// `:`, and the `method` name are already consumed; the cursor is at the call's
/// `(`. We emit the method call and close the grouping. Because we've committed
/// to the not-an-arrow interpretation, a trailing `->` is a hard error.
#[cfg(all(feature = "arrow", feature = "typing"))]
fn finish_grouped_method_call<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    receiver: String,
    method: String,
    start: TokenCell,
) -> Catch {
    devnote!(this it "finish_grouped_method_call");
    let (_set, getter) = resolve_etters(this, mc, f, it, receiver);
    this.emit_at(f, getter);
    let constant = this.identifer_constant(mc, f, method);
    this.emit_at(f, OpCode::METHOD_GET { constant });
    this.self_arg = true;
    // The receiver+method are on the stack; resume the infix loop so the call's
    // `(args)` and any trailing operators inside the parens (`(a:m() + 1)`) are
    // parsed normally.
    this.infix_loop(mc, f, it, Precedence::Assignment)?;
    expect_token!(
        this,
        it,
        CloseParen,
        this.error_at(SiltError::UnterminatedParenthesis(start.0, start.1))
    );
    if matches!(this.peek(it)?, Token::ArrowFunction) {
        // `(a:m()) -> …` is contradictory: we already committed to a method call
        return Err(this.error_at(SiltError::InvalidTokenPlacement(Token::ArrowFunction)));
    }
    close_group(this, f);
    Ok(())
}

/// If the expression just compiled was a spread `...` (argument-mode VARARG),
/// rewrite it to push exactly one value and clear the trailing flag. Used where
/// Lua truncates a vararg to its first value: a keyed table field or a
/// positional element that is not the last.
fn truncate_trailing_vararg(this: &mut Compiler, f: FnRef) {
    if !this.is_trailing_vararg() {
        return;
    }
    if let OpCode::VARARG { is_arg: true, .. } = f.chunk.read_last_code() {
        f.chunk.patch_last(OpCode::VARARG {
            is_arg: false,
            count: 1,
        });
        this.set_trailing_vararg(false);
    }
}

/// Positional constructor values gathered on the stack before a `TABLE_BUILD`
/// moves them into the table (Lua's `LFIELDS_PER_FLUSH`).
const TABLE_FLUSH: u8 = 50;

fn tabulate<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    _can_assign: bool,
) -> Catch {
    devnote!(this it "-> tabulate");
    this.emit_at(f, OpCode::NEW_TABLE);
    // not immediately closed
    if !matches!(this.peek(it)?, &Token::CloseBrace) {
        this.set_arg_mode(true);
        // `{t.x, y = 5}`: the fields are values, never a multiple-assignment target list
        let prev_multivar = this.can_multivar_set;
        this.set_can_multivar_set(false);
        let mut count = 0;
        // the last field was a positional call (`{a, f()}`), which then spreads
        let mut call_last;
        // check if index provided via brackets or ident, otherwise increment our count to build array at the end
        while {
            let start_brace = this.current_location;
            if match this.peek(it)? {
                Token::Identifier(_) => {
                    this.store(it);
                    if let Token::Assign = this.peek(it)? {
                        let ident = this.get_current()?.unwrap_identifier();
                        this.emit_identifer_constant_at(mc, f, ident.clone());
                        this.eat(it);
                        true
                    } else {
                        expression_single(this, mc, f, it, true)?; // we skip the store because the ip is already where it needs to be
                        false
                    }
                }
                Token::OpenBracket => {
                    this.eat(it);
                    expression_single(this, mc, f, it, false)?;
                    expect_token!(
                        this,
                        it,
                        CloseBracket,
                        this.error_at(SiltError::UnterminatedBracket(start_brace.0, start_brace.1))
                    );
                    expect_token!(this, it, Assign, this.error_at(SiltError::ExpectedAssign));
                    true
                }
                _ => {
                    expression_single(this, mc, f, it, false)?; // normal store expression
                    false
                }
            } {
                expression_single(this, mc, f, it, false)?;
                // `{k = ...}` takes only the first vararg value (Lua truncation).
                truncate_trailing_vararg(this, f);
                this.emit_at(f, OpCode::TABLE_INSERT { offset: count });
                call_last = false;
            } else {
                count += 1;
                call_last =
                    !this.grouped && matches!(f.chunk.read_last_code(), OpCode::CALL(_, 0, _));
            }

            match this.peek(it)? {
                // `,` and `;` are interchangeable field separators (Lua allows both). A
                // trailing separator is legal, so after eating one we stop if the next
                // token closes the table: `{1, 2, 3,}` / `{1; 2; 3}`.
                Token::Comma | Token::SemiColon => {
                    this.eat(it);
                    let more = !matches!(this.peek(it)?, Token::CloseBrace);
                    if more {
                        // `{..., x}`: a vararg that is not the last element is one value.
                        truncate_trailing_vararg(this, f);
                        // Move what is pending into the table every TABLE_FLUSH values,
                        // as Lua does: a constructor of any size then holds at most that
                        // many values on the stack, and `count` fits its operand.
                        if count == TABLE_FLUSH {
                            this.emit_at(f, OpCode::TABLE_BUILD { count, variadic: false });
                            count = 0;
                        }
                    }
                    more
                }
                Token::CloseBrace => false,
                _ => return Err(this.error_at(SiltError::TableExpectedCommaOrCloseBrace)),
            }
        } {
            // if args >= 255 {
            //     return Err(this.error_at(SiltError::TooManyParameters));
            // }
        }
        if count > 0 {
            // A trailing `...` spreads every overflow value, so the real element
            // count is only known at run time; flag the build like a variadic CALL.
            let variadic = this.is_trailing_vararg();
            if variadic {
                this.set_trailing_vararg(false);
            }
            // a trailing call keeps all its results; TABLE_BUILD counts them from
            // where the call left them, as a CALL does for a trailing argument
            if call_last {
                if let OpCode::CALL(a, 0, v) = *f.chunk.read_last_code() {
                    f.chunk.patch_last(OpCode::CALL(a, crate::code::MULTIRET, v));
                }
            }
            this.emit_at(f, OpCode::TABLE_BUILD { count, variadic });
        }
        this.set_arg_mode(false);
        this.set_can_multivar_set(prev_multivar);
    }

    expect_token!(
        this,
        it,
        CloseBrace,
        this.error_at(SiltError::TableExpectedCommaOrCloseBrace)
    );
    Ok(())
}

/** op unary or primary */
fn unary<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    _can_assign: bool,
) -> Catch {
    devnote!(this it "unary");
    let t = this.copy_store()?;
    // self.expression();

    this.parse_precedence(mc, f, it, Precedence::Unary, false)?;
    match t {
        Token::Op(Operator::Sub) => this.emit_at(f, OpCode::NEGATE),
        Token::Op(Operator::Not) => this.emit_at(f, OpCode::NOT),
        Token::Op(Operator::Length) => this.emit_at(f, OpCode::LENGTH),
        Token::Op(Operator::Tilde) => this.emit_at(f, OpCode::BIT_NOT),
        _ => {}
    }
    //     let operator = Self::de_op(self.eat_out());
    //     let location = self.get_last_loc();
    //     let right = self.unary();
    //     Expression::Unary {
    //         operator,
    //         right: Box::new(right),
    //         location,
    //     }
    // } else {
    //     self.anonymous_check()
    // }
    Ok(())
}

/// Walk down multiple table fields if necessary table1.table2.table3.field
fn table_indexer<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
) -> Result<usize, ErrorTuple> {
    let mut count = 0;
    while match this.peek(it)? {
        Token::OpenBracket => {
            this.eat(it);
            expression(this, mc, f, it, false)?;
            expect_token!(
                this,
                it,
                CloseBracket,
                this.error_at(SiltError::UnterminatedBracket(0, 0))
            );
            true
        }
        Token::Dot => {
            single_table_index(this, mc, f, it)?;
            true
        }
        _ => false,
    } {
        count += 1;
    }
    Ok(count)
}

fn single_table_index<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
) -> Result<(), ErrorTuple> {
    this.eat(it);
    let t = this.pop(it);
    this.current_location = t.1;
    let field = t.0?;
    devout!("table_indexer: {} p:{}", field, this.peek(it)?);
    if let Token::Identifier(ident) = field {
        this.emit_identifer_constant_at(mc, f, ident);
        this.dot_key_end = Some(f.chunk.code.len());
    } else {
        return Err(this.error_at(SiltError::ExpectedFieldIdentifier));
    }
    Ok(())
}

/// Consume `:method` after a receiver that is already on the stack and emit
/// `METHOD_GET`, leaving `[method, receiver]`. Caller sets `self_arg` so the
/// following call counts the receiver as the implicit first argument. Works for
/// any receiver expression (`t:m()`, `a.b:m()`, `f():m()`).
fn emit_method_get<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
) -> Catch {
    this.eat(it); // ':'
    let (res, loc) = this.pop(it);
    this.current_location = loc;
    let name = match res? {
        Token::Identifier(ident) => ident,
        _ => return Err(this.error_at(SiltError::ExpectedFieldIdentifier)),
    };
    let constant = this.identifer_constant(mc, f, name);
    this.emit_at(f, OpCode::METHOD_GET { constant });
    this.self_arg = true;
    Ok(())
}

/// Infix `:method` after any expression whose value is already on the stack —
/// e.g. `("hi"):upper()`, `f():m()`. The Pratt loop has already consumed the
/// `:` (via `store`), so unlike `emit_method_get` we read the method name
/// directly. Identifier/table receivers are handled earlier in `named_variable`,
/// so this only fires for grouped / call-result receivers.
fn method_infix<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    _can_assign: bool,
) -> Catch {
    devnote!(this it "method_infix");
    let (res, loc) = this.pop(it);
    this.current_location = loc;
    let name = match res? {
        Token::Identifier(ident) => ident,
        _ => return Err(this.error_at(SiltError::ExpectedFieldIdentifier)),
    };
    let constant = this.identifer_constant(mc, f, name);
    this.emit_at(f, OpCode::METHOD_GET { constant });
    this.self_arg = true;
    Ok(())
}

/// Read the end of a chain whose `count` keys are on the stack. A single `.name`
/// key merges with the read into one `TABLE_GET_BY_CONSTANT`: its CONSTANT was
/// the last instruction, and no jump can land between the two.
fn emit_chain_read(this: &mut Compiler, f: FnRef, count: u8) {
    if count == 1 && this.dot_key_end == Some(f.chunk.code.len()) {
        if let OpCode::CONSTANT { constant } = *f.chunk.read_last_code() {
            f.chunk.drop_last();
            #[cfg(feature = "typing")]
            this.tc_undo_push();
            this.emit_at(f, OpCode::TABLE_GET_BY_CONSTANT { constant });
            return;
        }
    }
    this.emit_at(f, OpCode::TABLE_GET { depth: count });
}

/// Pratt infix for `.field` — field access on ANY preceding expression (a grouped
/// expression, a call result, etc.), not just a bare variable (those are handled
/// eagerly inside `named_variable`). The receiver is already on the stack and the `.`
/// has been consumed by the infix loop; pop the field name and emit a single
/// `TABLE_GET`. Chained `.a.b` runs this once per link. This is what makes
/// `(a + b).x` / `f().field` parse.
fn dot_infix<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    _can_assign: bool,
) -> Catch {
    devnote!(this it "dot_infix");
    let (res, loc) = this.pop(it);
    this.current_location = loc;
    let constant = match res? {
        Token::Identifier(ident) => this.identifer_constant(mc, f, ident),
        _ => return Err(this.error_at(SiltError::ExpectedFieldIdentifier)),
    };
    this.emit_at(f, OpCode::TABLE_GET_BY_CONSTANT { constant });
    Ok(())
}

/// Pratt infix for `[key]` — index access on any preceding expression. The `[` has
/// been consumed by the infix loop; parse the key expression, expect `]`, and emit a
/// single `TABLE_GET`. Companion to `dot_infix` for `(expr)[k]` / `f()[k]`.
fn index_infix<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    _can_assign: bool,
) -> Catch {
    devnote!(this it "index_infix");
    expression(this, mc, f, it, false)?;
    expect_token!(
        this,
        it,
        CloseBracket,
        this.error_at(SiltError::UnterminatedBracket(0, 0))
    );
    this.emit_at(f, OpCode::TABLE_GET { depth: 1 });
    Ok(())
}

fn binary<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    _can_assign: bool,
) -> Catch {
    devnote!(this it "binary");
    let t = this.copy_store()?;
    let l = this.current_location;
    let rule = Compiler::get_rule(&t);
    this.parse_precedence(mc, f, it, rule.precedence.next(), false)?;
    if let Token::Op(op) = t {
        match op {
            Operator::Add => this.emit(f, OpCode::ADD, l),
            Operator::Sub => this.emit(f, OpCode::SUB, l),
            Operator::Multiply => this.emit(f, OpCode::MULTIPLY, l),
            Operator::Divide => this.emit(f, OpCode::DIVIDE, l),
            Operator::Modulus => this.emit(f, OpCode::MODULUS, l),
            Operator::FloorDivide => this.emit(f, OpCode::FLOOR_DIVIDE, l),
            Operator::BitAnd => this.emit(f, OpCode::BIT_AND, l),
            Operator::BitOr => this.emit(f, OpCode::BIT_OR, l),
            Operator::Tilde => this.emit(f, OpCode::BIT_XOR, l),
            Operator::ShiftLeft => this.emit(f, OpCode::SHIFT_LEFT, l),
            Operator::ShiftRight => this.emit(f, OpCode::SHIFT_RIGHT, l),

            Operator::Concat => this.emit(f, OpCode::CONCAT, l),

            Operator::Equal => this.emit(f, OpCode::EQUAL, l),
            Operator::NotEqual => this.emit(f, OpCode::NOT_EQUAL, l),
            Operator::Less => this.emit(f, OpCode::LESS, l),
            Operator::LessEqual => this.emit(f, OpCode::LESS_EQUAL, l),
            Operator::Greater => this.emit(f, OpCode::GREATER, l),
            Operator::GreaterEqual => this.emit(f, OpCode::GREATER_EQUAL, l),

            _ => todo!(),
        }
    }
    Ok(())
}

/// Right-associative `^`. Parses the RHS at its OWN precedence (not `.next()`)
/// so `2^2^3` groups as `2^(2^3)`. Because Exponent sits above Unary, `-2^2`
/// already parses as `-(2^2)` via the unary operand parse.
fn exponent<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    _can_assign: bool,
) -> Catch {
    devnote!(this it "exponent");
    let l = this.current_location;
    this.parse_precedence(mc, f, it, Precedence::Exponent, false)?;
    this.emit(f, OpCode::POWER, l);
    Ok(())
}

fn concat<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    _can_assign: bool,
) -> Catch {
    devnote!(this it "concat_binary");
    let t = this.copy_store()?;
    let l = this.current_location;
    let rule = Compiler::get_rule(&t);
    this.parse_precedence(mc, f, it, rule.precedence.next(), false)?;

    if let Token::Op(op) = t {
        match op {
            Operator::Concat => this.emit(f, OpCode::CONCAT, l),
            _ => todo!(),
        }
    }
    Ok(())
}

fn and<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    _can_assign: bool,
) -> Catch {
    devnote!(this it "and");
    let index = this.emit_index(f, OpCode::GOTO_IF_FALSE(0));
    this.emit_at(f, OpCode::POP);
    this.parse_precedence(mc, f, it, Precedence::And, false)?;
    this.patch(f, index)?;
    Ok(())
}

fn or<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    _can_assign: bool,
) -> Catch {
    devnote!(this it "or");

    // the goofy way
    // let index = this.emit_index(OpCode::GOTO_IF_FALSE(0));
    // let final_index = this.emit_index(OpCode::GOTO(0));
    // this.patch(index)?;
    // this.emit_at(OpCode::POP);
    // this.parse_precedence(Precedence::Or, false)?;
    // this.patch(final_index)?;

    let index = this.emit_index(f, OpCode::GOTO_IF_TRUE(0));
    this.emit_at(f, OpCode::POP);
    this.parse_precedence(mc, f, it, Precedence::Or, false)?;
    this.patch(f, index)?;
    Ok(())
}

fn integer<'c>(
    this: &mut Compiler,
    _mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    _it: &mut Peekable<Lexer>,
    _can_assign: bool,
) -> Catch {
    devnote!(this _it "integer");
    let t = this.copy_store()?;
    let value = if let Token::Integer(i) = t {
        Value::Integer(i)
    } else {
        unreachable!()
    };
    this.constant_at(f, value);
    Ok(())
}

fn number<'c>(
    this: &mut Compiler,
    _mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    _it: &mut Peekable<Lexer>,
    _can_assign: bool,
) -> Catch {
    devnote!(this _it "number");
    let t = this.copy_store()?;
    let value = if let Token::Number(n) = t {
        Value::Number(n)
    } else {
        unreachable!()
    };
    this.constant_at(f, value);
    Ok(())
}

fn string<'c>(
    this: &mut Compiler,
    _mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    _it: &mut Peekable<Lexer>,
    _can_assign: bool,
) -> Catch {
    devnote!(this _it "string");
    let t = this.copy_store()?;
    let value = if let Token::StringLiteral(s) = t {
        let id = this.const_ids.id(&s);
        Value::String(LuaStr::gc_const(_mc, s, id))
    } else {
        unreachable!()
    };
    this.constant_at(f, value);
    Ok(())
}

fn literal<'c>(
    this: &mut Compiler,
    _mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    _it: &mut Peekable<Lexer>,
    _can_assign: bool,
) -> Catch {
    devnote!(this _it "literal");
    let t = this.copy_store()?;
    match t {
        Token::Nil => this.emit_at(f, OpCode::NIL),
        Token::True => this.emit_at(f, OpCode::TRUE),
        Token::False => this.emit_at(f, OpCode::FALSE),
        _ => unreachable!(),
    }
    Ok(())
}

fn call<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    _can_assign: bool,
) -> Catch {
    devnote!(this it "call");
    // let t = this.take_store()?;
    // let l = this.current_location;
    // let rule = Compiler::get_rule(&t);
    // this.parse_precedence(rule.precedence.next(), false)?;
    // if let Token::OpenParen = t {
    //     let arg_count = this.argument_list()?;
    //     this.emit(OpCode::CALL { arg_count }, l);
    // }
    let start = this.current_location;

    // println!("{} ", "TIME TO COUNT".on_cyan());
    let arg_count = arguments(this, mc, f, it, start)?;
    devout!("{} {}", "ARG COUNT".on_cyan(), arg_count);
    // If the final argument was `...`, the call spreads the enclosing function's
    // variadic overflow, so the real argument count is resolved at runtime.
    let trailing_vararg = this.is_trailing_vararg();
    if trailing_vararg {
        this.set_trailing_vararg(false);
    }
    // If the final argument was itself a function call, it spreads ALL its return
    // values (Lua's open multiret). Mark that inner call multiret and flag this
    // call variadic so its true argument count is resolved from the stack at runtime.
    // `read_last_code()` is reliable here because, once argument parsing restores the
    // caller's `can_multivar_set`/`arg_mode` (see `arguments()`), a trailing local's getter
    // is drained before we reach this point — so the last emitted opcode truly reflects the
    // final argument (SILT-BUGS.md #1 was the arg-count clobber, not this detection).
    // With no arguments the last CALL is the callee itself (`f()()`), which gives
    // one value.
    let trailing_multiret = !trailing_vararg
        && arg_count > 0
        && !this.grouped
        && matches!(f.chunk.read_last_code(), OpCode::CALL(..));
    if trailing_multiret {
        // Copy the inner call's fields out (ending the borrow) before patching.
        let patched = match f.chunk.read_last_code() {
            OpCode::CALL(a, _, v) => Some(OpCode::CALL(*a, crate::code::MULTIRET, *v)),
            _ => None,
        };
        if let Some(op) = patched {
            f.chunk.patch_last(op);
            #[cfg(feature = "typing")]
            this.tc_open_last_call();
        }
    }
    let variadic = trailing_vararg || trailing_multiret;
    this.emit(f, OpCode::CALL(arg_count, 0, variadic), start);
    Ok(())
}

/// Emit the getter for the callee identifier that is the current token. Shared by
/// the string/table call-sugar paths, which (unlike the `(...)` path via
/// `named_variable`) must push the callee themselves before the single argument.
fn emit_sugar_callee<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
) -> Catch {
    let start = this.current_location;
    let get = match this.copy_store()? {
        Token::Identifier(ident) => resolve_etters(this, mc, f, it, ident).1,
        // `variable` only routes identifiers here.
        _ => unreachable!(),
    };
    this.emit(f, get, start);
    Ok(())
}

fn call_table<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    can_assign: bool,
) -> Catch {
    // Current token is the callee identifier; push it, then advance onto `{` and
    // build the table literal as the single argument.
    emit_sugar_callee(this, mc, f, it)?;
    let start = this.current_location;
    this.store(it); // current = `{`

    let prev_arg_mode = this.is_arg_mode();
    let prev_multivar = this.can_multivar_set;
    this.set_arg_mode(true);
    this.set_can_multivar_set(false);

    tabulate(this, mc, f, it, can_assign)?;

    this.set_arg_mode(prev_arg_mode);
    this.set_can_multivar_set(prev_multivar);
    this.emit(f, OpCode::CALL(1, 0, false), start);
    Ok(())
}

fn call_string<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    _can_assign: bool,
) -> Catch {
    // Current token is the callee identifier; push it, then advance onto the string
    // literal and emit it as the single argument.
    emit_sugar_callee(this, mc, f, it)?;
    let start = this.current_location;
    this.store(it); // current = the string literal

    let prev_arg_mode = this.is_arg_mode();
    let prev_multivar = this.can_multivar_set;
    this.set_arg_mode(true);
    this.set_can_multivar_set(false);

    string(this, mc, f, it, false)?;

    this.set_arg_mode(prev_arg_mode);
    this.set_can_multivar_set(prev_multivar);
    this.emit(f, OpCode::CALL(1, 0, false), start);
    Ok(())
}

fn arguments<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    start: TokenCell,
) -> Result<u8, ErrorTuple> {
    devnote!(this it "arguments");
    // Save and restore the caller's parsing context. A nested call argument (e.g.
    // `text(a, flr(8), y, col)`) recurses into `arguments()`, and if we reset these to
    // fixed defaults on exit we clobber the OUTER call's context — `can_multivar_set`
    // would come back `true`, so a following local (`y`) would start a multivar comma-walk
    // and swallow the next argument (`col`), losing an argument (SILT-BUGS.md #1).
    let prev_arg_mode = this.is_arg_mode();
    let prev_multivar = this.can_multivar_set;
    this.set_arg_mode(true);
    this.set_can_multivar_set(false);

    // self was pushed on the stack recently, include it and turn off
    let mut args = if this.self_arg {
        this.self_arg = false;
        1
    } else {
        0
    };
    // let mut _has_vararg = false;

    devout!("{} {}", "start with ".red(), args);
    if !matches!(this.peek(it)?, &Token::CloseParen) {
        while {
            // Check if this is a vararg expression
            if let Token::VarArg = this.peek(it)? {
                this.store(it); // consume the VarArg token
                vararg_variable(this, mc, f, it, false)?;
                args += 1;
                // Only a final `...` spreads; anywhere else it gives its first
                // value (nil when there are none), as in Lua.
                if let Token::Comma = this.peek(it)? {
                    truncate_trailing_vararg(this, f);
                    this.eat(it);
                    true
                } else {
                    false
                }
            } else {
                expression_single(this, mc, f, it, false)?;
                devout!("{}", "yeah ADD 1".red());
                args += 1;
                if let &Token::Comma = this.peek(it)? {
                    this.eat(it);
                    true
                } else {
                    false
                }
            }
        } {
            devout!("{} {}", "yeah done ading".red(), args);
            if args == 255 {
                return Err(this.error_at(SiltError::TooManyParameters));
            }
        }
    }
    this.set_arg_mode(prev_arg_mode);
    this.set_can_multivar_set(prev_multivar);

    expect_token!(
        this,
        it,
        CloseParen,
        this.error_at(SiltError::UnterminatedParenthesis(start.0, start.1))
    );
    devout!("arguments count: {}", args);

    // if has_vararg {
    //     Ok(255) // Special value indicating vararg call
    // } else {
    //     Ok(args)
    // }
    Ok(args)
}

fn print<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
) -> Catch {
    devnote!(this it "print");
    this.eat(it);
    expression(this, mc, f, it, false)?;
    this.emit_at(f, OpCode::PRINT);
    Ok(())
}

pub fn void<'c>(
    _this: &mut Compiler,
    _mc: &Mutation<'c>,
    _f: FnRef<'_, 'c>,
    _it: &mut Peekable<Lexer>,
    _can_assign: bool,
) -> Catch {
    devnote!(_this _it "void");
    Ok(())
}

pub(crate) fn to_op_string(name: Option<&str>) -> Option<String> {
    name.map(|o| o.to_string())
}

// pub fn invalid(_: &mut Compiler) { // TODO
//                                    // this.error(SiltError::InvalidExpression);
// }

// declare
// if var  return declare_staement
// return statement
// declare_statement
// eat identifier
// if equal then expresion
// otherwise return as nil binary assign

// ======
// ======
// ======
// ======

// fn assigner(&mut self, ident: Ident) -> Expression {
//     let tok = self.eat_out();

//     let location = self.get_last_loc();
//     match tok {
//         Token::Assign => Expression::Assign {
//             ident,
//             value: Box::new(self.expression()),
//             location,
//         },
//         Token::AddAssign => {
//             op_assign!(self, ident, Add)
//         }
//         Token::SubAssign => {
//             op_assign!(self, ident, Sub)
//         }
//         Token::MultiplyAssign => {
//             op_assign!(self, ident, Multiply)
//         }
//         Token::DivideAssign => {
//             op_assign!(self, ident, Divide)
//         }
//         Token::ModulusAssign => {
//             op_assign!(self, ident, Modulus)
//         }
//         _ => panic!("impossible"), //Statement::Expression(Expression::Variable {ident})
//     }
// }
