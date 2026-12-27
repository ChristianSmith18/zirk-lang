//! Building the syntax the compiler writes on the user's behalf.
//!
//! Every node gets a zero-width span of its own, which no node the user wrote
//! has, and every name the compiler introduces starts with `$`, which no
//! source can spell.

use std::cell::Cell;
use std::rc::Rc;

use zirk_ast::*;
use zirk_diagnostics::{FileId, Span};

pub(crate) struct Synth {
    file: FileId,
    start: u32,
    /// Shared by every `Synth` that writes into one program.
    count: Rc<Cell<u32>>,
}

impl Synth {
    /// Spans follow `start` in the order `count` gives them out.
    pub(crate) fn new(file: FileId, start: u32, count: Rc<Cell<u32>>) -> Self {
        Self { file, start, count }
    }

    pub(crate) fn span(&mut self) -> Span {
        self.count.set(self.count.get() + 1);
        let at = self.start + self.count.get();
        Span::in_file(self.file, at, at)
    }

    pub(crate) fn name(&mut self, name: &str) -> Ident {
        Ident::new(name, self.span())
    }

    pub(crate) fn fresh(&mut self) -> Ident {
        let span = self.span();
        Ident::new(format!("$t{}", span.start), span)
    }

    pub(crate) fn path(&mut self, name: &str) -> Expr {
        Expr::Path(self.name(name))
    }

    pub(crate) fn text(&mut self, value: impl Into<String>) -> Expr {
        Expr::Str(StrLit {
            value: value.into(),
            span: self.span(),
        })
    }

    pub(crate) fn int(&mut self, value: i128) -> Expr {
        Expr::Int(IntLit {
            value,
            span: self.span(),
        })
    }

    pub(crate) fn float(&mut self, text: &str) -> Expr {
        Expr::Float(FloatLit {
            text: text.into(),
            width: None,
            span: self.span(),
        })
    }

    pub(crate) fn boolean(&mut self, value: bool) -> Expr {
        Expr::Bool(BoolLit {
            value,
            span: self.span(),
        })
    }

    pub(crate) fn null(&mut self) -> Expr {
        Expr::Null(NullLit { span: self.span() })
    }

    pub(crate) fn binary(&mut self, op: BinaryOp, left: Expr, right: Expr) -> Expr {
        let span = self.span();
        self.binary_at(op, left, right, span)
    }

    pub(crate) fn binary_at(&mut self, op: BinaryOp, left: Expr, right: Expr, span: Span) -> Expr {
        Expr::Binary(BinaryExpr {
            op,
            left: Box::new(left),
            right: Box::new(right),
            op_span: span,
            span,
        })
    }

    pub(crate) fn not(&mut self, operand: Expr) -> Expr {
        Expr::Unary(UnaryExpr {
            op: UnaryOp::Not,
            operand: Box::new(operand),
            span: self.span(),
        })
    }

    pub(crate) fn field(&mut self, object: Expr, name: &str) -> Expr {
        let name = self.name(name);
        Expr::Field(FieldExpr {
            object: Box::new(object),
            name,
            safe: false,
            access: FieldAccess::Dot,
            span: self.span(),
        })
    }

    pub(crate) fn call(&mut self, callee: Expr, args: Vec<Expr>) -> Expr {
        Expr::Call(CallExpr {
            callee: Box::new(callee),
            type_args: Vec::new(),
            args: args.into_iter().map(Arg::positional).collect(),
            span: self.span(),
        })
    }

    pub(crate) fn call_named(&mut self, function: &str, args: Vec<Expr>) -> Expr {
        let callee = self.path(function);
        self.call(callee, args)
    }

    pub(crate) fn method(&mut self, object: Expr, name: &str) -> Expr {
        let callee = self.field(object, name);
        self.call(callee, Vec::new())
    }

    pub(crate) fn interpolated(&mut self, parts: Vec<InterpolatedPart>) -> Expr {
        Expr::Interpolated(InterpolatedStrExpr {
            parts,
            span: self.span(),
        })
    }

    pub(crate) fn block(&mut self, statements: Vec<Stmt>) -> Block {
        Block {
            statements,
            span: self.span(),
        }
    }

    pub(crate) fn statement(&mut self, expr: Expr) -> Stmt {
        Stmt::Expr(ExprStmt {
            expr,
            span: self.span(),
        })
    }

    pub(crate) fn declare(
        &mut self,
        mutability: Mutability,
        name: &Ident,
        ty: Option<&str>,
        value: Expr,
    ) -> Stmt {
        let ty = ty.map(|ty| TypeRef::new(ty, self.span()));
        Stmt::Let(LetStmt {
            mutability,
            pattern: Pattern::Binding(name.clone()),
            ty,
            init: Some(value),
            span: self.span(),
        })
    }

    pub(crate) fn assign(&mut self, name: &Ident, value: Expr) -> Stmt {
        let target = AssignTarget::Name(self.name(&name.name));
        Stmt::Assign(AssignStmt {
            target,
            value,
            span: self.span(),
        })
    }

    pub(crate) fn when(&mut self, condition: Expr, then: Vec<Stmt>) -> Stmt {
        let then_branch = self.block(then);
        Stmt::If(IfStmt {
            condition,
            then_branch,
            else_branch: None,
            span: self.span(),
        })
    }

    /// `loop { body }`
    pub(crate) fn forever(&mut self, body: Vec<Stmt>) -> Stmt {
        let body = self.block(body);
        Stmt::Loop(LoopStmt {
            kind: LoopKind::Loop,
            init: None,
            condition: None,
            step: None,
            body,
            span: self.span(),
        })
    }

    /// `if condition { break; }`
    pub(crate) fn break_when(&mut self, condition: Expr) -> Stmt {
        let stop = Stmt::Break(JumpStmt { span: self.span() });
        self.when(condition, vec![stop])
    }

    pub(crate) fn finally(&mut self, body: Vec<Stmt>, cleanup: Vec<Stmt>) -> Stmt {
        let body = self.block(body);
        let cleanup = self.block(cleanup);
        Stmt::Try(TryStmt {
            body,
            catches: Vec::new(),
            finally: Some(cleanup),
            span: self.span(),
        })
    }

    /// `match scrutinee { Ok(..) => { ok } Error(error) => { failed } }`
    pub(crate) fn match_result(
        &mut self,
        scrutinee: Expr,
        value: Option<&Ident>,
        ok: Vec<Stmt>,
        error: &Ident,
        failed: Vec<Stmt>,
    ) -> Stmt {
        let value = match value {
            Some(value) => Pattern::Binding(value.clone()),
            None => Pattern::Wildcard(self.span()),
        };
        let arms = [
            ("Ok", value, ok),
            ("Error", Pattern::Binding(error.clone()), failed),
        ]
        .into_iter()
        .map(|(variant, binding, body)| {
            let pattern = Pattern::Variant(VariantPattern {
                enum_name: self.name("Result"),
                variant: self.name(variant),
                bindings: vec![binding],
                span: self.span(),
            });
            MatchArm {
                pattern,
                body: ArmBody::Block(self.block(body)),
                span: self.span(),
            }
        })
        .collect();
        let matched = Expr::Match(MatchExpr {
            scrutinee: Box::new(scrutinee),
            with_binding: None,
            arms,
            acquisitions: Vec::new(),
            body: None,
            error: None,
            span: self.span(),
        });
        self.statement(matched)
    }

    pub(crate) fn catch(&mut self, ty: TypeRef, binding: Ident, body: Vec<Stmt>) -> CatchClause {
        let body = self.block(body);
        CatchClause {
            ty,
            binding,
            body,
            span: self.span(),
        }
    }

    pub(crate) fn attempt(&mut self, body: Vec<Stmt>, catches: Vec<CatchClause>) -> Stmt {
        let body = self.block(body);
        Stmt::Try(TryStmt {
            body,
            catches,
            finally: None,
            span: self.span(),
        })
    }
}
