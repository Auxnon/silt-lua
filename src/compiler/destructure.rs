//! Destructuring: `local {x, y = py} = v` takes fields by name, `local [a, b] = t`
//! takes `t[1]`, `t[2]`. The same patterns work after `:=` (new locals) and `=`
//! (existing variables), as `for` loop variables, and as parameters.
//!
//! A pattern compiles to the field reads it stands for: the value goes in a
//! hidden local slot, then each name is `slot.key` (`GET_LOCAL` then
//! `TABLE_GET_BY_CONSTANT`, or `CONSTANT` + `TABLE_GET` by index), exactly as
//! if written out by hand. No new opcodes, and the type checker sees ordinary
//! field reads.

use super::*;

/// Where a name's value comes from.
pub(super) enum Key {
    Field(String),
    Index(i64),
}

pub(super) struct Binding {
    pub key: Key,
    pub name: String,
    #[cfg(feature = "typing")]
    pub ty: Option<crate::types::Type>,
}

pub(super) struct Pattern {
    pub bindings: Vec<Binding>,
}

/// Parse a pattern starting at `{` or `[` (the next token).
///
/// - `{x, y = py, z: number, w = pw: number}`: by field name; `key = name` binds
///   `name` to `.key`, mirroring the constructor `{key = name}`.
/// - `[a, b: string]`: by position, from 1.
pub(super) fn parse_pattern(this: &mut Compiler, it: &mut Peekable<Lexer>) -> Result<Pattern, ErrorTuple> {
    let named = match this.peek(it)? {
        Token::OpenBrace => true,
        Token::OpenBracket => false,
        _ => return Err(this.error_at(SiltError::ExpectedPattern)),
    };
    let (_, open_at) = this.pop(it);
    this.current_location = open_at;
    let mut bindings = Vec::new();
    loop {
        if matches!(this.peek(it)?, Token::CloseBrace | Token::CloseBracket) {
            break;
        }
        let first = match this.pop(it) {
            (Ok(Token::Identifier(name)), loc) => {
                this.current_location = loc;
                name
            }
            (Ok(Token::OpenBrace | Token::OpenBracket), loc) => {
                this.current_location = loc;
                return Err(this.error_at(SiltError::NestedPattern));
            }
            (Ok(_), loc) => {
                this.current_location = loc;
                return Err(this.error_at(SiltError::ExpectedPattern));
            }
            (Err(e), _) => return Err(e),
        };
        let (key, name) = if named {
            if matches!(this.peek(it)?, Token::Assign) {
                this.eat(it);
                match this.pop(it) {
                    (Ok(Token::Identifier(name)), loc) => {
                        this.current_location = loc;
                        (Key::Field(first), name)
                    }
                    (Ok(Token::OpenBrace | Token::OpenBracket), loc) => {
                        this.current_location = loc;
                        return Err(this.error_at(SiltError::NestedPattern));
                    }
                    (Ok(_), loc) => {
                        this.current_location = loc;
                        return Err(this.error_at(SiltError::ExpectedPattern));
                    }
                    (Err(e), _) => return Err(e),
                }
            } else {
                (Key::Field(first.clone()), first)
            }
        } else {
            (Key::Index(bindings.len() as i64 + 1), first)
        };
        #[cfg(feature = "typing")]
        let ty = if matches!(this.peek(it)?, Token::Colon) {
            Some(parse_type_annotation(this, it)?)
        } else {
            None
        };
        bindings.push(Binding {
            key,
            name,
            #[cfg(feature = "typing")]
            ty,
        });
        if matches!(this.peek(it)?, Token::Comma) {
            this.eat(it);
        } else {
            break;
        }
    }
    let close_ok = match this.peek(it)? {
        Token::CloseBrace => named,
        Token::CloseBracket => !named,
        _ => false,
    };
    if !close_ok {
        return Err(this.error_at(SiltError::ExpectedToken(if named {
            Token::CloseBrace
        } else {
            Token::CloseBracket
        })));
    }
    this.eat(it);
    if bindings.is_empty() {
        return Err(this.error_at(SiltError::ExpectedPattern));
    }
    Ok(Pattern { bindings })
}

/// At a statement starting with `{`: is it a pattern, `{…} =` or `{…} :=`? A
/// constructor statement (`{a, b}` as an implicit return) looks the same up to
/// the closing brace, so scan ahead on a copy of the token stream.
pub(super) fn brace_starts_pattern(it: &Peekable<Lexer>) -> bool {
    let mut look = it.clone();
    let mut depth = 0usize;
    loop {
        match look.next() {
            Some(Ok((Token::Comment, _))) => {}
            Some(Ok((Token::OpenBrace, _))) => depth += 1,
            Some(Ok((Token::CloseBrace, _))) => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    break;
                }
            }
            Some(Ok(_)) => {}
            _ => return false,
        }
    }
    loop {
        match look.next() {
            Some(Ok((Token::Comment, _))) => {}
            Some(Ok((t, _))) => {
                return matches!(t, Token::Assign | Token::Op(Operator::ColonEquals))
            }
            _ => return false,
        }
    }
}

/// Is the next token a `[` that opens a pattern statement? It must start a new
/// line, open with a name (`[a,`, `[a]`, `[a:`), and have `=` or `:=` after its
/// `]`. Otherwise a `[` after an expression indexes it, as in Lua: `t` then
/// `[1] = 5` on the next line still assigns `t[1]`. Only `t` then `[i] = 5`
/// changes meaning, and nobody splits an index that way.
pub(super) fn bracket_pattern_ahead(this: &mut Compiler, it: &mut Peekable<Lexer>) -> bool {
    let last_line = this.last_end.0;
    match this.peek_triple(it) {
        Ok((Token::OpenBracket, at)) if at.line > last_line => {}
        _ => return false,
    }
    let mut look = it.clone();
    let mut next = || loop {
        match look.next() {
            Some(Ok((Token::Comment, _))) => {}
            Some(Ok((t, _))) => return Some(t),
            _ => return None,
        }
    };
    next(); // `[`
    if !matches!(next(), Some(Token::Identifier(_))) {
        return false;
    }
    match next() {
        Some(Token::Comma | Token::Colon) => {}
        Some(Token::CloseBracket) => return matches!(next(), Some(Token::Assign | Token::Op(Operator::ColonEquals))),
        _ => return false,
    }
    let mut depth = 1usize;
    loop {
        match next() {
            Some(Token::OpenBracket) => depth += 1,
            Some(Token::CloseBracket) => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            Some(_) => {}
            None => return false,
        }
    }
    matches!(next(), Some(Token::Assign | Token::Op(Operator::ColonEquals)))
}

/// The `GET_LOCAL` index of the local at `i` in `this.locals`.
fn slot_of(this: &Compiler, i: usize) -> u8 {
    let offset = if this.functional_depth > 0 {
        this.local_functional_offset[this.functional_depth - 1]
    } else {
        0
    };
    (i - offset) as u8
}

/// Read one binding's value from the local at `src` onto the stack.
fn emit_read<'c>(this: &mut Compiler, mc: &Mutation<'c>, f: FnRef<'_, 'c>, src: u8, key: &Key) {
    this.emit_at(f, OpCode::GET_LOCAL { index: src });
    match key {
        Key::Field(name) => {
            let constant = this.identifer_constant(mc, f, name.clone());
            this.emit_at(f, OpCode::TABLE_GET_BY_CONSTANT { constant });
        }
        Key::Index(i) => {
            this.constant_at(f, Value::Integer(*i));
            this.emit_at(f, OpCode::TABLE_GET { depth: 1 });
        }
    }
}

/// With the value to take apart just pushed (and not yet a local), declare the
/// pattern's names as new locals. They come into scope after the statement, so
/// `local {x} = x` reads the outer `x`, as `local x = x.x` would.
pub(super) fn declare_pattern<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    pattern: Pattern,
) -> Catch {
    let mark = this.pending_locals.len();
    add_local_placeholder(this)?;
    // the hidden local has the value's type, so each read sees its fields
    #[cfg(feature = "typing")]
    {
        let ty = this.tc_top();
        if let Some(local) = this.locals.last_mut() {
            local.ty = ty;
        }
    }
    let src = slot_of(this, this.locals.len() - 1);
    let n = pattern.bindings.len();
    for b in pattern.bindings {
        emit_read(this, mc, f, src, &b.key);
        declare_pending_local(this, b.name)?;
        #[cfg(feature = "typing")]
        if let Some(ty) = b.ty {
            if let Some(local) = this.locals.last_mut() {
                local.ty = ty;
            }
        }
    }
    #[cfg(feature = "typing")]
    this.tc_declare_locals(n + 1, this.current_location);
    #[cfg(not(feature = "typing"))]
    let _ = n;
    name_pending_locals(this, mark);
    Ok(())
}

/// A loop variable or parameter taken apart: `src` is its index in `locals`.
/// Its names are in scope at once (the body that follows uses them).
pub(super) fn declare_from<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    src: usize,
    pattern: Pattern,
) -> Catch {
    let slot = slot_of(this, src);
    let n = pattern.bindings.len();
    for b in pattern.bindings {
        emit_read(this, mc, f, slot, &b.key);
        add_local(this, b.name)?;
        #[cfg(feature = "typing")]
        if let Some(ty) = b.ty {
            if let Some(local) = this.locals.last_mut() {
                local.ty = ty;
            }
        }
    }
    #[cfg(feature = "typing")]
    this.tc_declare_locals(n, this.current_location);
    #[cfg(not(feature = "typing"))]
    let _ = n;
    Ok(())
}

/// A parameter or loop variable written as a pattern: its slot is a hidden local
/// (named, so a function's signature counts it, but never by a name code can
/// write), and `pattern` is read from it at the top of the body.
pub(super) fn add_pattern_slot(this: &mut Compiler) -> Result<usize, ErrorTuple> {
    add_local(this, String::new())?;
    Ok(this.locals.len() - 1)
}

/// Is the `(` just consumed the start of an arrow's parameter list that opens
/// with a pattern, `({x, y}) -> …`? Scans to the matching `)` for a `->`.
#[cfg(feature = "arrow")]
pub(super) fn paren_is_arrow_params(it: &Peekable<Lexer>) -> bool {
    let mut look = it.clone();
    let mut depth = 1usize;
    loop {
        match look.next() {
            Some(Ok((Token::Comment, _))) => {}
            Some(Ok((Token::OpenParen, _))) => depth += 1,
            Some(Ok((Token::CloseParen, _))) => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            Some(Ok(_)) => {}
            _ => return false,
        }
    }
    loop {
        match look.next() {
            Some(Ok((Token::Comment, _))) => {}
            Some(Ok((t, _))) => return matches!(t, Token::ArrowFunction),
            _ => return false,
        }
    }
}

/// With the value just pushed, assign the pattern's names to existing variables
/// (`{x, y} = v`), then drop the value.
fn assign_pattern<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
    pattern: Pattern,
) -> Catch {
    add_local_placeholder(this)?;
    // the hidden local has the value's type, so each read sees its fields
    #[cfg(feature = "typing")]
    {
        let ty = this.tc_top();
        if let Some(local) = this.locals.last_mut() {
            local.ty = ty;
        }
    }
    let src = slot_of(this, this.locals.len() - 1);
    for b in pattern.bindings {
        #[cfg(feature = "typing")]
        if b.ty.is_some() {
            return Err(this.error_at(SiltError::PatternTypeOnAssignment));
        }
        emit_read(this, mc, f, src, &b.key);
        let (setter, _) = resolve_etters(this, mc, f, it, b.name);
        this.emit_at(f, setter);
    }
    this.locals.pop();
    this.local_count -= 1;
    this.emit_at(f, OpCode::POP);
    Ok(())
}

/// The value a pattern takes apart: one expression.
fn pattern_value<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
) -> Catch {
    this.expected_multi = 1;
    let multivar = this.can_multivar_set;
    this.set_can_multivar_set(false);
    let r = expression_single(this, mc, f, it, false);
    this.set_can_multivar_set(multivar);
    r?;
    if matches!(this.peek(it)?, Token::Comma) {
        return Err(this.error_at(SiltError::PatternTakesOneValue));
    }
    Ok(())
}

/// `local {…} = v` / `local […] = v`, after `local`.
pub(super) fn local_pattern<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
) -> Catch {
    pre_statement(this);
    // `local` set this for the names that follow it; the value's own names
    // are reads
    this.local_declare_mode = false;
    let pattern = parse_pattern(this, it)?;
    expect_token!(this it Assign);
    pattern_value(this, mc, f, it)?;
    declare_pattern(this, mc, f, pattern)
}

/// A statement starting with a pattern: `{…} := v` declares, `{…} = v` assigns.
pub(super) fn pattern_statement<'c>(
    this: &mut Compiler,
    mc: &Mutation<'c>,
    f: FnRef<'_, 'c>,
    it: &mut Peekable<Lexer>,
) -> Catch {
    pre_statement(this);
    let pattern = parse_pattern(this, it)?;
    match this.peek(it)? {
        #[cfg(feature = "short-declare")]
        Token::Op(Operator::ColonEquals) => {
            this.eat(it);
            pattern_value(this, mc, f, it)?;
            declare_pattern(this, mc, f, pattern)
        }
        Token::Assign => {
            this.eat(it);
            pattern_value(this, mc, f, it)?;
            assign_pattern(this, mc, f, it, pattern)
        }
        t => {
            let t = t.clone();
            Err(this.error_at(SiltError::InvalidTokenPlacement(t)))
        }
    }
}
