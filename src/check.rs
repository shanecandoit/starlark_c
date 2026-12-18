//! What can be learned from a script without running it: the signature of
//! `main`, the libraries it loads, and the `size` metric (and `literals` with
//! the `table` feature).

use serde_json::Value as J;
use serde_json::json;
use starlark::syntax::AstModule;
use starlark::syntax::Dialect;
use starlark::syntax::DialectTypes;
use starlark_syntax::codemap::CodeMap;
use starlark_syntax::lexer::Lexer;
use starlark_syntax::lexer::Token;
#[cfg(feature = "table")]
use starlark_syntax::syntax::ast::AstExpr;
use starlark_syntax::syntax::ast::AstStmt;
#[cfg(feature = "table")]
use starlark_syntax::syntax::ast::ExprP;
use starlark_syntax::syntax::ast::ParameterP;
use starlark_syntax::syntax::ast::StmtP;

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

/// The names of main's parameters annotated exactly `float`. A JSON int
/// passed to one of them becomes a float, because many JSON writers (Lua,
/// JavaScript) write 100.0 as 100.
pub fn float_params(ast: &AstModule) -> Vec<String> {
    let sig = main_signature(ast);
    let Some(params) = sig["params"].as_array() else { return Vec::new() };
    params
        .iter()
        .filter(|p| p["type"] == "float")
        .filter_map(|p| p["name"].as_str().map(str::to_owned))
        .collect()
}

/// `main`'s parameters and their annotations, as written. Null if the module
/// has no top-level `main` (a library).
fn main_signature(ast: &AstModule) -> J {
    let top: Vec<&AstStmt> = match &ast.statement().node {
        StmtP::Statements(stmts) => stmts.iter().collect(),
        _ => vec![ast.statement()],
    };
    let text = |span| ast.file_span(span).source_span().to_owned();
    for stmt in top {
        let StmtP::Def(def) = &stmt.node else { continue };
        if def.name.node.ident != "main" {
            continue;
        }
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
        return json!({
            "params": params,
            "returns": def.return_type.as_ref().map(|t| text(t.span)),
        });
    }
    J::Null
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
