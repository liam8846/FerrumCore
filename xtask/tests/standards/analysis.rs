use proc_macro2::Span;
use std::collections::BTreeSet;
use std::fmt;
use syn::visit::{self, Visit};
use syn::{Block, Expr, FnArg, Generics, Signature};

pub(super) struct Issue {
    pub(super) line: usize,
    rule: &'static str,
    detail: String,
}

impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.rule, self.detail)
    }
}

struct Review {
    code: BTreeSet<usize>,
    issues: Vec<Issue>,
    depth: usize,
}

impl Review {
    fn limit(&mut self, line: usize, rule: &'static str, kind: &str, count: usize, max: usize) {
        if count > max {
            self.issues.push(Issue {
                line,
                rule,
                detail: format!("{kind} {count} 超過 {max}，請拆分職責"),
            });
        }
    }

    fn function(&mut self, sig: &Signature, body: &Block) {
        let start = sig.fn_token.span.start().line;
        let end = body.brace_token.span.close().end().line;
        let size = self.code.range(start..=end).count();
        self.limit(start, "FC-CPL-002", "函式行數", size, 80);
    }

    fn unsafe_at(&mut self, span: Span) {
        self.issues.push(Issue {
            line: span.start().line,
            rule: "FC-SAF-001",
            detail: "請使用安全的 Rust 介面".into(),
        });
    }
}

impl<'ast> Visit<'ast> for Review {
    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        self.function(&item.sig, &item.block);
        visit::visit_item_fn(self, item);
    }
    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        self.function(&item.sig, &item.block);
        visit::visit_impl_item_fn(self, item);
    }
    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        if let Some(body) = &item.default {
            self.function(&item.sig, body);
        }
        visit::visit_trait_item_fn(self, item);
    }
    fn visit_signature(&mut self, sig: &'ast Signature) {
        let count = sig
            .inputs
            .iter()
            .filter(|arg| matches!(arg, FnArg::Typed(_)))
            .count();
        self.limit(
            sig.fn_token.span.start().line,
            "FC-CPL-004",
            "參數",
            count,
            7,
        );
        if let Some(token) = &sig.unsafety {
            self.unsafe_at(token.span);
        }
        visit::visit_signature(self, sig);
    }
    fn visit_generics(&mut self, generics: &'ast Generics) {
        if let Some(token) = &generics.lt_token {
            self.limit(
                token.span.start().line,
                "FC-CPL-005",
                "泛型參數",
                generics.params.len(),
                5,
            );
        }
        visit::visit_generics(self, generics);
    }
    fn visit_expr_if(&mut self, node: &'ast syn::ExprIf) {
        self.visit_expr(&node.cond);
        self.visit_block(&node.then_branch);
        if let Some((_, branch)) = &node.else_branch {
            if let Expr::If(next) = branch.as_ref() {
                self.visit_expr_if(next);
            } else {
                self.visit_expr(branch);
            }
        }
    }
    fn visit_expr(&mut self, expr: &'ast Expr) {
        let span = match expr {
            Expr::If(n) => n.if_token.span,
            Expr::Match(n) => n.match_token.span,
            Expr::ForLoop(n) => n.for_token.span,
            Expr::While(n) => n.while_token.span,
            Expr::Loop(n) => n.loop_token.span,
            Expr::Unsafe(n) => {
                self.unsafe_at(n.unsafe_token.span);
                return visit::visit_expr(self, expr);
            }
            _ => return visit::visit_expr(self, expr),
        };
        self.depth += 1;
        self.limit(
            span.start().line,
            "FC-CPL-003",
            "控制流程深度",
            self.depth,
            5,
        );
        visit::visit_expr(self, expr);
        self.depth -= 1;
    }
}

pub(super) fn audit(source: &str) -> Result<Vec<Issue>, String> {
    let tokens = source
        .parse::<proc_macro2::TokenStream>()
        .map_err(|err| err.to_string())?;
    let syntax = syn::parse2::<syn::File>(tokens.clone())
        .map_err(|err| format!("第 {} 行 {err}", err.span().start().line))?;
    let (code, comments) = super::lexical::inspect(source, tokens);
    let mut review = Review {
        code,
        issues: Vec::new(),
        depth: 0,
    };
    for line in comments {
        review.issues.push(Issue {
            line,
            rule: "FC-RST-001",
            detail: "僅允許行式文件，請以命名或重構表達意圖".into(),
        });
    }
    review.limit(1, "FC-CPL-001", "檔案行數", review.code.len(), 600);
    review.visit_file(&syntax);
    Ok(review.issues)
}

#[test]
fn accepts_limits_and_rejects_first_excess() {
    for (rule, valid, invalid) in [
        (
            "FC-CPL-001",
            "const _:()=();\n".repeat(600),
            "const _:()=();\n".repeat(601),
        ),
        (
            "FC-CPL-002",
            format!("fn a(){{\n{}}}", "a();\n".repeat(78)),
            format!("fn a(){{\n{}}}", "a();\n".repeat(79)),
        ),
        (
            "FC-CPL-003",
            "fn a(){if a{if b{while c{loop{if d{}}}}}}".into(),
            "fn a(){if a{if b{while c{loop{if d{if e{}}}}}}}".into(),
        ),
        (
            "FC-CPL-004",
            "impl A{fn a(&self,a:A,b:B,c:C,d:D,e:E,f:F,g:G){}}".into(),
            "fn a(a:A,b:B,c:C,d:D,e:E,f:F,g:G,h:H){}".into(),
        ),
        (
            "FC-CPL-005",
            "struct A<B,C,D,E,F>;".into(),
            "struct A<B,C,D,E,F,G>;".into(),
        ),
        (
            "FC-SAF-001",
            "fn f(){}".into(),
            "fn f(){unsafe{f()}}".into(),
        ),
        (
            "FC-RST-001",
            "/// 說明\nfn f(){}".into(),
            "fn f(){} // 文字".into(),
        ),
    ] {
        assert!(audit(&valid).expect("合法語法").is_empty(), "{rule}");
        assert!(
            audit(&invalid)
                .expect("合法語法")
                .iter()
                .any(|item| item.rule == rule),
            "{rule}"
        );
    }
}

#[test]
fn branches_share_a_level_and_invalid_syntax_is_an_error() {
    assert!(
        audit("fn f(){if a{}else if b{}else if c{}else if d{}else if e{}else if f{}}")
            .expect("分支")
            .is_empty()
    );
    assert!(audit("fn ()").is_err());
}
