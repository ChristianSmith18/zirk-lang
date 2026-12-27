//! The structure of a generated program. The reducer edits this structure and
//! the text is rendered from it.

use std::fmt::Write as _;

/// The type of an expression, as far as the generator and reducer need it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ty {
    Int(IntTy),
    Bool,
    Str,
    /// Anything the reducer must not replace by a literal.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntTy {
    I8,
    I16,
    I32,
    I64,
    U8,
    U32,
}

impl IntTy {
    pub fn name(self) -> &'static str {
        match self {
            IntTy::I8 => "Int8",
            IntTy::I16 => "Int16",
            IntTy::I32 => "Int32",
            IntTy::I64 => "Int64",
            IntTy::U8 => "UInt8",
            IntTy::U32 => "UInt32",
        }
    }

    pub fn signed(self) -> bool {
        !matches!(self, IntTy::U8 | IntTy::U32)
    }

    /// Every integer value in a generated program is smaller than this in
    /// magnitude, so that sums stay in range.
    pub fn modulus(self) -> i64 {
        match self {
            IntTy::I8 => 50,
            IntTy::I16 => 150,
            IntTy::I32 => 10_000,
            IntTy::I64 => 1_000_000,
            IntTy::U8 => 100,
            IntTy::U32 => 10_000,
        }
    }

    /// Operands of a product are first reduced below this.
    pub fn factor(self) -> i64 {
        match self {
            IntTy::I8 => 11,
            IntTy::U8 => 15,
            IntTy::I16 => 150,
            IntTy::I32 | IntTy::U32 => 10_000,
            IntTy::I64 => 1_000_000,
        }
    }
}

/// An expression: a template whose `{}` holes are filled by the children.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expr {
    pub ty: Ty,
    /// Text around the children; always one more piece than there are.
    pub pieces: Vec<String>,
    pub children: Vec<Expr>,
}

impl Expr {
    pub fn atom(ty: Ty, text: impl Into<String>) -> Self {
        Self {
            ty,
            pieces: vec![text.into()],
            children: Vec::new(),
        }
    }

    /// `template` marks each child with `@`.
    pub fn node(ty: Ty, template: &str, children: Vec<Expr>) -> Self {
        let pieces: Vec<String> = template.split('@').map(str::to_owned).collect();
        debug_assert_eq!(pieces.len(), children.len() + 1, "{template}");
        Self {
            ty,
            pieces,
            children,
        }
    }

    pub fn render(&self, out: &mut String) {
        for (index, piece) in self.pieces.iter().enumerate() {
            out.push_str(piece);
            if let Some(child) = self.children.get(index) {
                child.render(out);
            }
        }
    }
}

/// A statement: header expressions and nested blocks between pieces of text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stmt {
    /// Name this statement introduces, when it declares one.
    pub defines: Option<String>,
    pub parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Text(String),
    Expr(Expr),
    /// The statements between a pair of braces.
    Block(Vec<Stmt>),
}

impl Stmt {
    /// `template` marks each expression with `@`.
    pub fn line(template: &str, exprs: Vec<Expr>) -> Self {
        let mut pieces = template.split('@');
        let mut parts = vec![Part::Text(pieces.next().unwrap_or("").to_owned())];
        for (expr, piece) in exprs.into_iter().zip(pieces) {
            parts.push(Part::Expr(expr));
            parts.push(Part::Text(piece.to_owned()));
        }
        Self {
            defines: None,
            parts,
        }
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self {
            defines: None,
            parts: vec![Part::Text(text.into())],
        }
    }

    pub fn defining(mut self, name: &str) -> Self {
        self.defines = Some(name.to_owned());
        self
    }

    fn render(&self, out: &mut String, depth: usize) {
        indent(out, depth);
        for part in &self.parts {
            match part {
                Part::Text(text) => out.push_str(text),
                Part::Expr(expr) => expr.render(out),
                Part::Block(body) => {
                    out.push_str("{\n");
                    for stmt in body {
                        stmt.render(out, depth + 1);
                    }
                    indent(out, depth);
                    out.push('}');
                }
            }
        }
        out.push('\n');
    }
}

fn indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("    ");
    }
}

/// A top-level declaration: a function, class, contract, or enum.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    pub body: Stmt,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Program {
    pub items: Vec<Item>,
    /// The top-level statements.
    pub main: Vec<Stmt>,
}

impl Program {
    pub fn render(&self) -> String {
        let mut out = String::new();
        out.push_str("import { println } from std.io::stdout;\n");
        out.push_str("import { List, Map } from std.collections;\n");
        for item in &self.items {
            out.push('\n');
            item.body.render(&mut out, 0);
        }
        out.push('\n');
        for stmt in &self.main {
            stmt.render(&mut out, 0);
        }
        out
    }

    /// Lines of the rendered text, a simple measure of size.
    pub fn lines(&self) -> usize {
        let mut text = String::new();
        let _ = text.write_str(&self.render());
        text.lines().filter(|line| !line.trim().is_empty()).count()
    }
}
