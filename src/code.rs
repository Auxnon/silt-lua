use gc_arena::Collect;
use std::fmt::{self, Display, Formatter};

/// Sentinel `want` value on `CALL` meaning "this call produces ALL its return
/// values" (Lua's open multiret), used when a call is the trailing argument of
/// another call so the outer call can spread them. Distinct from any real target
/// count (the compiler caps argument/assignment counts well below 255).
pub const MULTIRET: u8 = u8::MAX;

/// Index into a chunk's constant table. u16, not u8: a chunk with more than 256
/// constants (a data-heavy script's top level) used to wrap silently and read the
/// wrong constant. OpCode is 4 bytes either way — the u16 jump operands already
/// set its size — so the wider index costs nothing per instruction.
pub type ConstIndex = u16;

#[allow(non_camel_case_types, clippy::upper_case_acronyms)]
#[derive(Clone, Debug, PartialEq, Collect)]
#[collect(no_drop)]
pub enum OpCode {
    CONSTANT {
        constant: ConstIndex,
    },
    CLOSURE {
        constant: ConstIndex,
    },
    DEFINE_GLOBAL {
        constant: ConstIndex,
    },
    GET_GLOBAL {
        constant: ConstIndex,
    },
    SET_GLOBAL {
        constant: ConstIndex,
    },
    DEFINE_LOCAL {
        constant: ConstIndex,
    },
    GET_LOCAL {
        index: u8,
    },
    SET_LOCAL {
        index: u8,
    },
    GET_UPVALUE {
        index: u8,
    },
    SET_UPVALUE {
        index: u8,
    },
    // TODO this the size bottleneck but we were considering word size anyway soooooo
    // TODO also we could explore a popless goto_if for if statements while conditionals still use the pop variant
    GOTO_IF_FALSE(u16),
    GOTO_IF_TRUE(u16),
    // TODO this should replace normal goto_if_false
    POP_AND_GOTO_IF_FALSE(u16),
    /** Compares 2nd(end) and 3rd(iter) value on stack, if greater then forward by X, otherwise push 3rd(iter) on to new stack  */
    FOR_NUMERIC(u16),
    /** Numeric-for loop tail: increment the iterator (3rd-from-top) by the step (top),
     *  re-test against the limit, and either push the new loop variable and REWIND by X
     *  to the loop body, or fall through to exit. Fuses INCREMENT + bound-check + REWIND
     *  into one op. `.1` first drops the body's `.1` locals: the body's scope-end
     *  POPS folded in, so the steady-state loop runs `body + FORLOOP` per iteration. */
    FORLOOP(u16, u8),
    FORWARD(u16),
    REWIND(u16),
    RETURN(u8),
    /// `return x` for a local `x`: return that local as RETURN(1) would, one
    /// dispatch instead of GET_LOCAL + RETURN. The compiler keeps the RETURN(1)
    /// after it, since a short-circuit (`return a and x`) can jump straight there.
    RETURN_LOCAL { index: u8 },
    POP,
    POPS(u8),
    CLOSE_UPVALUES(u8),
    ADD,
    SUB,
    MULTIPLY,
    DIVIDE,
    NEGATE,
    CONCAT,
    NOT,
    NIL,
    // TODO is it dumb to want to not spam Nil OpCodes?
    /// Push N number of Nils to the stack
    NILS(u8),
    TRUE,
    FALSE,
    EQUAL,
    NOT_EQUAL,
    LESS,
    LESS_EQUAL,
    GREATER,
    GREATER_EQUAL,
    PRINT,
    META(u8),
    /// Call function with CALL.0 parameters, and CALL.1 count of desired assignments. On call frame return, pops
    /// stack until CALL.1 is met, even if nils
    CALL(u8, u8,bool),
    /// `return f(args)` in a non-root function: like CALL(.0, _, .1) but the callee
    /// *replaces* the current frame (its upvalues closed, `[f, args]` slid down to
    /// the frame's base) and returns with the caller's `multi_return`. Constant
    /// stack for tail recursion, and all of `f`'s results pass through. A native
    /// callee takes the plain CALL path, followed by the RETURN that follows it.
    TAILCALL(u8, bool),
    /// Push vararg values onto stack from starting point
    VARARG {
        /// is the argument of a function call or a table, not assignment
        is_arg: bool,
        count: u8,
    },
    /// tell the VM we expect n values for next assignment before resetting, otherwise 1
    NEED(u8),
    REGISTER_UPVALUE {
        index: u8,
        neighboring: bool,
    },

    LITERAL {
        dest: u8,
        literal: u8,
    },
    LENGTH,
    NEW_TABLE,
    TABLE_INSERT {
        offset: u8,
    },
    /// Move the top `count` values into the table below them (constructor array
    /// part). `variadic`: the last element was a spread `...`, so the real count is
    /// `count - 1 + <this frame's vararg overflow>`, resolved at run time like a
    /// variadic CALL.
    TABLE_BUILD {
        count: u8,
        variadic: bool,
    },
    TABLE_GET {
        depth: u8,
    },
    TABLE_GET_BY_CONSTANT {
        constant: ConstIndex,
    },
    TABLE_GET_FROM {
        index: u8,
    },
    /** depth indicates how many index contansts are on the stack. Statement does not need pop */
    TABLE_SET {
        depth: u8,
    },
    /** Method lookup for `obj:method(...)`. The fully-evaluated receiver is on
     * top of the stack; this looks up `receiver[constant]` and leaves
     * `[method, receiver]` so the receiver becomes the implicit `self` arg.
     * Mirrors PUC-Lua's OP_SELF and works for any receiver expression. */
    METHOD_GET {
        constant: ConstIndex,
    },
    // TABLE_SET_BY_CONSTANT {
    //     constant: u8,
    // },
    /** Increment a local value at index with top of stack*/
    INCREMENT {
        index: u8,
    },
    /// `%` floored modulo (Lua semantics)
    MODULUS,
    /// `^` exponentiation — always yields a float
    POWER,
    /// `//` floor division
    FLOOR_DIVIDE,
    /// `&` bitwise and (integer operands)
    BIT_AND,
    /// `|` bitwise or
    BIT_OR,
    /// `~` (binary) bitwise xor
    BIT_XOR,
    /// `~` (unary) bitwise not
    BIT_NOT,
    /// `<<` left shift
    SHIFT_LEFT,
    /// `>>` right shift
    SHIFT_RIGHT,
    /// Generic `for v1..vn in f, s, control do`. The iterator triple is the top
    /// three stack values (f, s, control). Calls `f(s, control)`; if the first
    /// result is nil, jumps `exit` to leave the loop; otherwise updates `control`
    /// and pushes `count` loop variables for the body.
    FOR_GENERIC {
        count: u8,
        exit: u16,
    },
    /// Duplicate the top `n` stack values in order (used by compound assignment
    /// to a table field so the receiver+keys can feed both a GET and a SET).
    DUP_N(u8),
    /// `return a, f()` / `return a, ...`: RETURN(.0) whose last value is open —
    /// the call or `...` before it left any number of values, counted from where
    /// they start. Its own opcode so a plain RETURN never checks for that.
    RETURN_OPEN(u8),
}


impl OpCode {
    /// Can the VM fuse a number push with this op (see `fuse_operand!`)?
    #[inline]
    pub(crate) fn fuses(&self) -> bool {
        matches!(
            self,
            OpCode::ADD
                | OpCode::SUB
                | OpCode::MULTIPLY
                | OpCode::EQUAL
                | OpCode::NOT_EQUAL
                | OpCode::LESS
                | OpCode::LESS_EQUAL
                | OpCode::GREATER
                | OpCode::GREATER_EQUAL
        )
    }
}

impl Display for OpCode {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::CALL(i, m,v) => write!(f, "OP_CALL({},{},{})", i, m,v),
            Self::TAILCALL(i, v) => write!(f, "OP_TAILCALL({},{})", i, v),
            Self::VARARG { is_arg, count } => write!(f, "OP_VARARG({},{})", is_arg, count),
            Self::REGISTER_UPVALUE {
                index: i,
                neighboring: n,
            } => write!(f, "OP_REG_UPVALUE {} {}", if *n { "⬆️" } else { "⬆️⬆️" }, i),
            Self::GET_UPVALUE { index: i } => {
                write!(f, "OP_GET_UPVALUE {}", i)
            }
            Self::SET_UPVALUE { index: i } => {
                write!(f, "OP_SET_UPVALUE {}", i)
            }
            Self::META(_) => write!(f, "META"),
            Self::GOTO_IF_FALSE(offset) => {
                write!(f, "OP_GOTO_IF_FALSE {}", offset)
            }
            Self::POP_AND_GOTO_IF_FALSE(offset) => {
                write!(f, "OP_POP_AND_GOTO_IF_FALSE {}", offset)
            }
            Self::GOTO_IF_TRUE(offset) => {
                write!(f, "OP_GOTO_IF_TRUE {}", offset)
            }
            Self::FORWARD(offset) => write!(f, "OP_FORWARD {}", offset),
            Self::REWIND(offset) => write!(f, "OP_REWIND {}", offset),
            Self::FORLOOP(offset, pop) => write!(f, "OP_FORLOOP {} pop {}", offset, pop),
            Self::FOR_NUMERIC(offset) => {
                write!(f, "OP_FOR_NUMERIC {}", offset)
            }
            Self::DEFINE_GLOBAL { constant } => {
                write!(f, "OP_DEFINE_GLOBAL {}", constant)
            }
            Self::GET_GLOBAL { constant } => {
                write!(f, "OP_GET_GLOBAL {}", constant)
            }
            Self::DEFINE_LOCAL { constant } => {
                write!(f, "OP_DEFINE_LOCAL {}", constant)
            }
            Self::NEED(u) => write!(f, "OP_NEED {}", u),
            Self::RETURN(u) => write!(f, "OP_RETURNx{}", u),
            Self::RETURN_LOCAL { index } => write!(f, "OP_RETURN_LOCAL {}", index),
            Self::RETURN_OPEN(u) => write!(f, "OP_RETURN_OPENx{}", u),
            Self::POP => write!(f, "OP_POP"),
            Self::POPS(n) => {
                write!(f, "OP_POPx{}", n)
            }
            Self::CLOSE_UPVALUES(n) => {
                write!(f, "OP_CLOSE_UPVALUEx{}", n)
            }
            Self::CONSTANT { constant } => {
                write!(f, "OP_CONSTANT {}", constant)
            }
            Self::CLOSURE { constant } => {
                write!(f, "OP_CLOSURE {}", constant)
            }
            Self::ADD => {
                write!(f, "OP_ADD")
            }
            Self::SUB => {
                write!(f, "OP_SUBTRACT")
            }
            Self::MULTIPLY => {
                write!(f, "OP_MULTIPLY")
            }
            Self::DIVIDE => {
                write!(f, "OP_DIVIDE")
            }
            Self::NEGATE => write!(f, "OP_NEGATE"),
            Self::CONCAT => write!(f, "OP_CONCAT"),
            Self::LITERAL { dest, literal } => {
                write!(f, "OP_LITERAL {} {}", dest, literal)
            }
            Self::NIL => write!(f, "OP_NIL"),
            Self::NILS(n) => write!(f, "OP_NILS x{}", n),
            Self::TRUE => write!(f, "OP_TRUE"),
            Self::FALSE => write!(f, "OP_FALSE"),
            Self::NOT => write!(f, "OP_NOT"),
            Self::PRINT => write!(f, "OP_PRINT"),

            Self::EQUAL => write!(f, "OP_EQUAL"),
            Self::NOT_EQUAL => write!(f, "OP_NOT_EQUAL"),
            Self::LESS => write!(f, "OP_LESS"),
            Self::LESS_EQUAL => write!(f, "OP_LESS_EQUAL"),
            Self::GREATER => write!(f, "OP_GREATER"),
            Self::GREATER_EQUAL => write!(f, "OP_GREATER_EQUAL"),
            Self::SET_GLOBAL { constant } => {
                write!(f, "OP_SET_GLOBAL {}", constant)
            }
            Self::GET_LOCAL { index } => {
                write!(f, "OP_GET_LOCAL {}", index)
            }
            Self::SET_LOCAL { index } => {
                write!(f, "OP_SET_LOCAL {}", index)
            }
            Self::LENGTH => write!(f, "OP_LENGTH"),
            Self::NEW_TABLE => write!(f, "OP_NEW_TABLE"),
            Self::TABLE_INSERT { offset } => write!(f, "OP_TABLE_INSERT @{}", offset),
            Self::TABLE_BUILD { count, variadic } => {
                write!(f, "OP_TABLE_BUILD [;{}{}]", count, if *variadic { "+..." } else { "" })
            }
            Self::TABLE_GET { depth } => write!(f, "OP_TABLE_GET {}[]", depth),
            Self::TABLE_GET_BY_CONSTANT { constant } => {
                write!(f, "OP_TABLE_GET_BY_CONSTANT {}", constant)
            }
            Self::TABLE_GET_FROM { index } => {
                write!(f, "OP_TABLE_GET_FROM {}", index)
            }
            Self::TABLE_SET { depth } => write!(f, "OP_TABLE_SET {}[]", depth),
            Self::METHOD_GET { constant } => write!(f, "OP_METHOD_GET {}", constant),
            // Self::TABLE_SET_BY_CONSTANT { constant } => {
            //     write!(f, "OP_TABLE_SET_BY_CONSTANT {}", constant)
            // }
            Self::INCREMENT { index } => write!(f, "OP_INCREMENT {}", index),
            Self::MODULUS => write!(f, "OP_MODULUS"),
            Self::POWER => write!(f, "OP_POWER"),
            Self::FLOOR_DIVIDE => write!(f, "OP_FLOOR_DIVIDE"),
            Self::BIT_AND => write!(f, "OP_BIT_AND"),
            Self::BIT_OR => write!(f, "OP_BIT_OR"),
            Self::BIT_XOR => write!(f, "OP_BIT_XOR"),
            Self::BIT_NOT => write!(f, "OP_BIT_NOT"),
            Self::SHIFT_LEFT => write!(f, "OP_SHIFT_LEFT"),
            Self::SHIFT_RIGHT => write!(f, "OP_SHIFT_RIGHT"),
            Self::DUP_N(n) => write!(f, "OP_DUP_N {}", n),
            Self::FOR_GENERIC { count, exit } => write!(f, "OP_FOR_GENERIC {}[{}]", count, exit),
        }
    }
}

