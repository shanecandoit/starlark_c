//! What can be learned from a script without running it: the signature of
//! `main`, the libraries it loads, and the `size` metric (and `literals` with
//! the `table` feature).

use std::collections::HashMap;

use serde_json::Value as J;
use serde_json::json;
use starlark::syntax::AstModule;
use starlark::syntax::Dialect;
use starlark::syntax::DialectTypes;
use starlark_syntax::codemap::CodeMap;
use starlark_syntax::lexer::Lexer;
use starlark_syntax::lexer::Token;
use starlark_syntax::syntax::ast::AstExpr;
use starlark_syntax::syntax::ast::AstNoPayload;
use starlark_syntax::syntax::ast::AstStmt;
use starlark_syntax::syntax::ast::BinOp;
use starlark_syntax::syntax::ast::DefP;
use starlark_syntax::syntax::ast::ExprP;
use starlark_syntax::syntax::ast::ParameterP;
use starlark_syntax::syntax::ast::StmtP;

use crate::json::Hint;

/// The language: standard Starlark plus type annotations, `load`, and
/// f-strings.
pub fn dialect() -> Dialect {
    Dialect {
        enable_types: DialectTypes::Enable,
        enable_load: true,
        enable_f_strings: true,
        ..Dialect::Standard
    }
}

pub fn check(filename: &str, source: &str) -> J {
    let ast = match AstModule::parse(filename, source.to_owned(), &dialect()) {
        Ok(ast) => ast,
        Err(e) => return json!({ "ok": false, "kind": "parse", "error": e.to_string() }),
    };
    let loads: Vec<String> = ast.loads().iter().map(|l| l.module_id.to_owned()).collect();
    #[allow(unused_mut)]
    let mut j = json!({
        "ok": true,
        "main": main_signature(&ast),
        "loads": loads,
        "size": size(source),
    });
    #[cfg(feature = "table")]
    {
        j["literals"] = json!(literals(&ast));
    }
    j
}

/// The top-level `def main`, if there is one.
fn main_def(ast: &AstModule) -> Option<&DefP<AstNoPayload>> {
    let top: Vec<&AstStmt> = match &ast.statement().node {
        StmtP::Statements(stmts) => stmts.iter().collect(),
        _ => vec![ast.statement()],
    };
    top.into_iter().find_map(|stmt| match &stmt.node {
        StmtP::Def(def) if def.name.node.ident == "main" => Some(def),
        _ => None,
    })
}

/// `main`'s parameters and their annotations, as written. Null if the module
/// has no top-level `main` (a library).
fn main_signature(ast: &AstModule) -> J {
    let Some(def) = main_def(ast) else { return J::Null };
    let text = |span| ast.file_span(span).source_span().to_owned();
    let mut params = Vec::new();
    for p in &def.params {
        let (kind, name, ty, has_default) = match &p.node {
            ParameterP::Normal(name, ty, default) => ("normal", name, ty, default.is_some()),
            ParameterP::Args(name, ty) => ("args", name, ty, false),
            ParameterP::KwArgs(name, ty) => ("kwargs", name, ty, false),
            ParameterP::Slash | ParameterP::NoArgs => continue,
        };
        params.push(json!({
            "name": name.node.ident,
            "kind": kind,
            "type": ty.as_ref().map(|t| text(t.span)),
            "default": has_default,
        }));
    }
    json!({
        "params": params,
        "returns": def.return_type.as_ref().map(|t| text(t.span)),
    })
}

/// How to read each of main's inputs, from main's annotations.
#[derive(Default)]
pub struct InputHints {
    /// Every named parameter, annotated or not.
    pub named: HashMap<String, Hint>,
    /// For the other inputs, which land in `**kwargs`. starlark-rust checks
    /// a `**kwargs` annotation against the whole dict, so it's written
    /// `**kw: dict[str, float]`, and this is the hint for one value.
    pub kwargs: Option<Hint>,
}

impl InputHints {
    pub fn get(&self, name: &str) -> &Hint {
        self.named.get(name).or(self.kwargs.as_ref()).unwrap_or(&Hint::Any)
    }
}

pub fn input_hints(ast: &AstModule) -> InputHints {
    let mut hints = InputHints::default();
    let Some(def) = main_def(ast) else { return hints };
    for p in &def.params {
        match &p.node {
            ParameterP::Normal(name, ty, _) => {
                let h = ty.as_ref().map_or(Hint::Any, |ty| hint(&ty.node.expr));
                hints.named.insert(name.node.ident.clone(), h);
            }
            ParameterP::KwArgs(_, Some(ty)) => {
                if let Hint::Dict(h) = hint(&ty.node.expr) {
                    hints.kwargs = Some(*h);
                }
            }
            _ => {}
        }
    }
    hints
}

/// The `Hint` for one annotation: where a JSON int should become a float.
fn hint(ty: &AstExpr) -> Hint {
    fn name(e: &AstExpr) -> Option<&str> {
        match &e.node {
            ExprP::Identifier(id) => Some(id.node.ident.as_str()),
            _ => None,
        }
    }
    match &ty.node {
        ExprP::Identifier(id) if id.node.ident == "float" => Hint::Float,
        ExprP::Index(b) if name(&b.0) == Some("list") => Hint::List(Box::new(hint(&b.1))),
        ExprP::Index2(b) if name(&b.0) == Some("dict") => Hint::Dict(Box::new(hint(&b.2))),
        // `T | None`: JSON null is None whatever the hint.
        ExprP::Op(a, BinOp::BitOr, b) if name(b) == Some("None") => hint(a),
        ExprP::Op(a, BinOp::BitOr, b) if name(a) == Some("None") => hint(b),
        _ => Hint::Any,
    }
}

/// Cells in `table(...)` literals: every element of a list or tuple written
/// directly as a `table` argument.
#[cfg(feature = "table")]
fn literals(ast: &AstModule) -> u64 {
    fn walk_expr(e: &AstExpr, n: &mut u64) {
        if let ExprP::Call(callee, args) = &e.node {
            if matches!(&callee.node, ExprP::Identifier(id) if id.node.ident == "table") {
                for arg in &args.args {
                    if let ExprP::List(xs) | ExprP::Tuple(xs) = &arg.expr().node {
                        *n += xs.len() as u64;
                    }
                }
            }
        }
        e.node.visit_expr(|child| walk_expr(child, n));
    }
    let mut n = 0;
    ast.statement().visit_expr(|e| walk_expr(e, &mut n));
    n
}

/// The `size` metric: tokens, not counting comments, docstrings, newlines and
/// indentation.
pub fn size(source: &str) -> u64 {
    let codemap = CodeMap::new("size".to_owned(), source.to_owned());
    let tokens: Vec<Token> = Lexer::new(source, &dialect(), codemap)
        .map_while(|lexeme| lexeme.ok().map(|(_, t, _)| t))
        .filter(|t| !matches!(t, Token::Comment(_)))
        .collect();

    let layout = |t: &Token| matches!(t, Token::Newline | Token::Indent | Token::Dedent | Token::Tabs);
    // A docstring is a string alone on its line, first in the module or first
    // in a function body.
    let is_docstring = |i: usize| {
        matches!(tokens.get(i), Some(Token::String(_)))
            && matches!(tokens.get(i + 1), None | Some(Token::Newline))
    };

    let mut count = 0;
    let mut skip_docstring_at = tokens.iter().position(|t| !layout(t));
    let mut in_def_header = false;
    let mut depth = 0i32;
    for (i, t) in tokens.iter().enumerate() {
        if skip_docstring_at == Some(i) && is_docstring(i) {
            continue;
        }
        match t {
            Token::Def => in_def_header = true,
            Token::OpeningRound | Token::OpeningSquare | Token::OpeningCurly => depth += 1,
            Token::ClosingRound | Token::ClosingSquare | Token::ClosingCurly => depth -= 1,
            Token::Colon if in_def_header && depth == 0 => {
                in_def_header = false;
                // `def f(...):` NEWLINE INDENT "docstring"
                if matches!(tokens.get(i + 1), Some(Token::Newline))
                    && matches!(tokens.get(i + 2), Some(Token::Indent))
                {
                    skip_docstring_at = Some(i + 3);
                }
            }
            _ => {}
        }
        if !layout(t) {
            count += 1;
        }
    }
    count
}
