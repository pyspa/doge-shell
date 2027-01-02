//! Track open lists up to the symbol being edited. The draft may be incomplete,
//! so keep names and list positions only, without building or evaluating an AST.
use super::{Value, parser, symbol_char};

#[derive(Default, PartialEq)]
enum Role {
    #[default]
    Expression,
    Parameters,
    Declarations,
    Binding,
    Quoted,
}

#[derive(Default)]
struct Frame<'a> {
    role: Role,
    count: usize,
    head: Option<&'a str>,
    second: Option<&'a str>,
    names: Vec<&'a str>,
}

impl<'a> Frame<'a> {
    fn child_role(&self) -> Role {
        match (&self.role, self.head, self.count) {
            (Role::Quoted, Some("comma"), 1) => Role::Expression,
            (Role::Quoted, _, _) | (Role::Expression, Some("quote"), 1) => Role::Quoted,
            (Role::Expression, Some("let" | "v-let" | "value-let"), 1) => Role::Declarations,
            (Role::Declarations, _, _) => Role::Binding,
            (Role::Expression, Some("defun" | "fn" | "defmacro"), 2)
            | (Role::Expression, Some("lambda"), 1) => Role::Parameters,
            _ => Role::Expression,
        }
    }

    fn element(&mut self, symbol: Option<&'a str>) {
        if self.role == Role::Parameters {
            if let Some(name) = symbol
                && self.names.last() != Some(&"...")
            {
                self.names.push(name);
            }
        } else if self.count == 0 {
            self.head = symbol;
        } else if self.count == 1 {
            self.second = symbol;
        }
        self.count += 1;
    }

    // Only carry completed definitions between consecutive body forms.
    // In particular, the two branches of an if do not share their definitions.
    fn in_body(&self) -> bool {
        self.role == Role::Expression
            && match self.head {
                Some("begin") => self.count > 1,
                Some("let" | "v-let" | "value-let" | "lambda" | "when") => self.count > 2,
                Some("defun" | "fn" | "defmacro") => self.count > 3,
                _ => false,
            }
    }
}

#[derive(Default)]
pub(super) struct Scope<'a> {
    stack: Vec<Frame<'a>>,
    atom_end: usize,
    prefix: Option<char>,
}

impl<'a> Scope<'a> {
    /// Called by the completion scanner outside strings and comments.
    pub(super) fn observe(&mut self, before: &'a str, i: usize, c: char) {
        if i < self.atom_end {
            return;
        }
        let prefix = self.prefix.take();
        match c {
            '\'' | ',' => self.prefix = Some(c),
            '(' => {
                let mut role = Role::Expression;
                if let Some(parent) = self.stack.last_mut() {
                    role = parent.child_role();
                    parent.element(None);
                }
                match prefix {
                    Some('\'') => role = Role::Quoted,
                    Some(',') => role = Role::Expression,
                    _ => {}
                }
                self.stack.push(Frame {
                    role,
                    ..Frame::default()
                });
            }
            ')' => self.close(),
            _ => {
                let Some(frame) = self.stack.last_mut() else {
                    return;
                };
                let symbol = if symbol_char(c) {
                    let rest = &before[i..];
                    let len = rest.find(|ch| !symbol_char(ch)).unwrap_or(rest.len());
                    self.atom_end = i + len;
                    let name = &rest[..len];
                    prefix.is_none().then_some(name)
                } else {
                    None
                };
                frame.element(symbol);
            }
        }
    }

    fn close(&mut self) {
        let Some(frame) = self.stack.pop() else {
            return;
        };
        let Some(parent) = self.stack.last_mut() else {
            return;
        };
        match frame.role {
            // The interpreter evaluates let clauses sequentially. The next
            // initializer can see a binding only after its own clause closes.
            Role::Binding if frame.count >= 2 => parent.names.extend(frame.head),
            Role::Declarations | Role::Parameters => parent.names.extend(frame.names),
            Role::Expression if parent.in_body() => match frame.head {
                Some("define") if frame.count >= 3 => parent.names.extend(frame.second),
                Some("begin") => parent.names.extend(frame.names),
                _ => {}
            },
            _ => {}
        }
    }

    pub(super) fn names(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.stack
            .iter()
            .rev()
            .filter(|frame| frame.role != Role::Parameters)
            .flat_map(|frame| frame.names.iter().rev().copied())
            // Let the reader distinguish symbols from numbers, nil and booleans.
            .filter(|name| {
                !name.starts_with(':')
                    && matches!(parser::parse(name).next(), Some(Ok(Value::Symbol(_))))
            })
    }
}
